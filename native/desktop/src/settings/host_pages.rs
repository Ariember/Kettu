use gpui::{
    ClipboardItem, Context, Div, Entity, FontWeight, SharedString, div, img, prelude::*, px,
};
use gpui_component::input::{Input, InputState};

use crate::{
    Message, Page, Pane, Workbench,
    ui::{col, icon, row},
};

use super::{
    ProxyMode, SectionId, SubPage, TokenUnit,
    controls::{
        PillTone, card, danger_btn, empty_state_card, first_group_head, ghost_btn, group_head,
        inline_select_menu, nav_row, page_header, primary_btn, secondary_btn, segmented,
        select_trigger, setting_block_row, setting_row, status_pill, subpage_header, switch_btn,
    },
    host_os_mark,
};

pub(crate) fn render_remote_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();
    let host_name = this.sidebar.host_name.clone();

    if this.settings.subpage == Some(SubPage::HostDetail) {
        return col()
            .child(subpage_header(
                t,
                "back-from-host-detail",
                t.tr("Remote control", "远程控制"),
                t.tr("This computer", "本机"),
                t.tr(
                    "Local host identity advertised when pairing phones or secondary desktops.",
                    "与其他电脑或手机配对时展示的本机标识与运行环境。",
                ),
                cx,
                |this, _, cx| {
                    this.settings.subpage = None;
                    this.settings.scroll_epoch += 1;
                    cx.notify();
                },
            ))
            .child(
                card(t, true)
                    .child(setting_row(
                        t,
                        "host-display-name",
                        flashed,
                        true,
                        t.tr("Computer name", "电脑名称"),
                        Some(t.tr(
                            "Detected from local system hostname.",
                            "读取自当前设备主机名。",
                        )),
                        status_pill(t, PillTone::Neutral, &host_name),
                    ))
                    .child(setting_row(
                        t,
                        "host-platform",
                        flashed,
                        false,
                        t.tr("Platform & runtime", "系统平台与运行时"),
                        Some(t.tr(
                            "Pure Rust GPUI frontend (local preview).",
                            "纯 Rust GPUI 原生前端（本地预览模式）。",
                        )),
                        status_pill(
                            t,
                            PillTone::Accent,
                            if cfg!(target_os = "windows") {
                                "Windows · GPUI"
                            } else if cfg!(target_os = "macos") {
                                "macOS · GPUI"
                            } else {
                                "Linux · GPUI"
                            },
                        ),
                    )),
            );
    }

    let remote_on = this.settings.remote_access;
    let cloud_on = this.settings.use_kettu_cloud;
    let sleep_seg = segmented(
        t,
        "seg-remote-sleep",
        this.settings.remote_prevent_sleep,
        &[
            (0usize, t.tr("Never", "从不")),
            (1, t.tr("While working", "运行时")),
            (2, t.tr("Always", "始终")),
        ],
        cx,
        |this, val, _, cx| {
            this.settings.remote_prevent_sleep = val;
            cx.notify();
        },
    );
    let name_seg = segmented(
        t,
        "seg-remote-self-name",
        this.settings.remote_this_computer_name_mode,
        &[
            (0usize, t.tr("System name", "系统名称")),
            (1, t.tr("Custom", "自定义")),
        ],
        cx,
        |this, val, _, cx| {
            this.settings.remote_this_computer_name_mode = val;
            cx.notify();
        },
    );

    let mut page = col()
        .child(page_header(
            t,
            t.tr("Remote control", "远程控制"),
            t.tr(
                "Let phones and other computers connect to this computer: devices, relay, direct connection, port tunnels, and file inbox.",
                "让手机和其他电脑连到这台电脑：设备、中继、直连、端口隧道和文件收件箱。",
            ),
        ))
        .child(
            card(t, true)
                .child(setting_row(
                    t,
                    "remote-access",
                    flashed,
                    true,
                    t.tr("Remote access", "远程访问"),
                    Some(t.tr(
                        "End-to-end encrypted channel for paired devices.",
                        "开启端到端加密通道，仅供已完成密钥配对的设备访问。",
                    )),
                    switch_btn(
                        t,
                        "sw-remote-access",
                        remote_on,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.remote_access = !this.settings.remote_access;
                            cx.notify();
                        },
                    ),
                ))
                .when(remote_on, |el| {
                    el.child(setting_row(
                        t,
                        "remote-host-name",
                        flashed,
                        false,
                        t.tr("This computer's name", "这台电脑的名字"),
                        Some(t.tr(
                            "How this computer appears on your other devices.",
                            "你的设备上显示的这台电脑的名字。",
                        )),
                        status_pill(t, PillTone::Neutral, &host_name),
                    ))
                    .child(setting_row(
                        t,
                        "remote-prevent-sleep",
                        flashed,
                        false,
                        t.tr("Prevent sleep", "防止休眠"),
                        Some(t.tr(
                            "Keep this computer awake so paired devices can reach it.",
                            "保持这台电脑不休眠，以便已配对设备随时连回。",
                        )),
                        sleep_seg,
                    ))
                })
                .child(setting_row(
                    t,
                    "remote-desktop-row",
                    flashed,
                    false,
                    t.tr("Remote desktop", "远程桌面"),
                    Some(t.tr(
                        "Let paired devices view and control this desktop over an end-to-end encrypted channel.",
                        "让已配对设备通过端到端加密通道查看并操控这台电脑的桌面画面。",
                    )),
                    secondary_btn(
                        t,
                        "btn-remote-desktop-market",
                        t.tr("Manage in Marketplace", "在市场中管理"),
                        Some("ArrowUpRight01Icon"),
                        cx,
                        |this, window, cx| {
                            this.close_settings(window, cx);
                            this.navigate(Page::Marketplace, window, cx);
                        },
                    ),
                )),
        )
        .child(group_head(
            t,
            t.tr("Devices", "设备"),
            Some(0),
            Some(
                secondary_btn(
                    t,
                    "btn-add-device-qr",
                    t.tr("Add device…", "添加设备…"),
                    Some("Add01Icon"),
                    cx,
                    |this, _, cx| {
                        let msg = this.theme.tr(
                            "Device pairing UI placeholder — remote-host pairing is not yet wired.",
                            "添加设备 UI 占位：原生远程配对服务尚未接入。",
                        );
                        this.notice(msg, cx);
                    },
                )
                .into_any_element(),
            ),
            None,
        ))
        .child(empty_state_card(
            t,
            "SmartPhone01Icon",
            t.tr("No devices yet", "还没有设备"),
            t.tr(
                "Scan a QR code from Kettu on iPhone, iPad, or Android, or paste a pairing link on another computer.",
                "用 iPhone、iPad 或 Android 手机上的 Kettu 扫码，或者在另一台电脑的 Kettu 里打开 设置 › 电脑 › 添加电脑…，粘贴链接。",
            ),
            None,
        ));

    if remote_on {
        page = page
            .child(group_head(t, t.tr("Relay", "中继"), None, None, None))
            .child(
                card(t, false)
                    .child(setting_row(
                        t,
                        "remote-relay",
                        flashed,
                        true,
                        t.tr("Kettu relay", "Kettu 中继"),
                        Some(if cloud_on {
                            t.tr(
                                "Reach this computer from anywhere once signed in.",
                                "在哪都连得上。登录后经端到端加密中继连接。",
                            )
                        } else {
                            t.tr(
                                "Disabled while Kettu cloud is turned off in Account.",
                                "已在「账号」中关闭 Kettu 云服务。",
                            )
                        }),
                        status_pill(
                            t,
                            PillTone::Neutral,
                            if cloud_on {
                                t.tr("Not connected", "未连接")
                            } else {
                                t.tr("Cloud off", "云服务已关")
                            },
                        ),
                    ))
                    .child(setting_row(
                        t,
                        "remote-own-relay",
                        flashed,
                        false,
                        t.tr("Own relay", "自建中继"),
                        Some(t.tr(
                            "Connect through your own kettu-relay server.",
                            "通过你自己的 kettu-relay 服务器建立连接。",
                        )),
                        status_pill(t, PillTone::Neutral, t.tr("Not configured", "未配置")),
                    )),
            )
            .child(group_head(
                t,
                t.tr("Direct connection", "直连"),
                None,
                None,
                None,
            ))
            .child(
                card(t, false)
                    .child(setting_row(
                        t,
                        "remote-lan",
                        flashed,
                        true,
                        t.tr("Direct connection", "直连"),
                        Some(t.tr(
                            "Connect over the same network, VPN, or forwarded port.",
                            "在同一网络、VPN 或你转发的端口上连接。",
                        )),
                        switch_btn(
                            t,
                            "sw-remote-direct",
                            this.settings.remote_direct,
                            false,
                            cx,
                            |this, _, cx| {
                                this.settings.remote_direct = !this.settings.remote_direct;
                                cx.notify();
                            },
                        ),
                    ))
                    .child(setting_row(
                        t,
                        "remote-direct-web",
                        flashed,
                        false,
                        t.tr("LAN HTTP web client", "局域网 HTTP 网页端"),
                        Some(t.tr(
                            "Serve the web client over plain HTTP on the direct port inside trusted private networks.",
                            "在直连端口上通过明文 HTTP 提供网页客户端，仅在可信私有局域网或 VPN 中开启。",
                        )),
                        switch_btn(
                            t,
                            "sw-remote-direct-web",
                            this.settings.remote_direct_web,
                            false,
                            cx,
                            |this, _, cx| {
                                this.settings.remote_direct_web = !this.settings.remote_direct_web;
                                cx.notify();
                            },
                        ),
                    ))
                    .child(setting_row(
                        t,
                        "remote-direct-port",
                        flashed,
                        false,
                        t.tr("Port", "端口"),
                        Some(t.tr(
                            "Picked at random on first start and kept steady afterwards.",
                            "第一次随机选定，之后保持不变。",
                        )),
                        status_pill(t, PillTone::Neutral, t.tr("Auto", "自动")),
                    )),
            )
            .child(group_head(
                t,
                t.tr("Port tunnels", "端口隧道"),
                None,
                None,
                Some(t.tr(
                    "Loopback 127.0.0.1 and ::1 only; traffic runs on an encrypted data lane.",
                    "仅放行本机 127.0.0.1 与 ::1，流量独立运行在加密数据面（Data Lane）。",
                )),
            ))
            .child(
                card(t, false)
                    .child(setting_row(
                        t,
                        "remote-user-forwards",
                        flashed,
                        true,
                        t.tr(
                            "Allow paired devices to open port tunnels",
                            "允许已配对设备建立端口隧道",
                        ),
                        None,
                        switch_btn(
                            t,
                            "sw-remote-forwards",
                            this.settings.remote_allow_forwards,
                            false,
                            cx,
                            |this, _, cx| {
                                this.settings.remote_allow_forwards =
                                    !this.settings.remote_allow_forwards;
                                cx.notify();
                            },
                        ),
                    ))
                    .when(this.settings.remote_allow_forwards, |el| {
                        el.child(setting_row(
                            t,
                            "remote-lan-forwards",
                            flashed,
                            false,
                            t.tr("Allow forwarding LAN addresses", "允许转发局域网地址"),
                            Some(t.tr(
                                "Off by default. Also allow paired devices to forward reachable LAN ports.",
                                "默认关闭。开启后，已配对设备也可经由该主机转发局域网内其他可达地址的端口。",
                            )),
                            switch_btn(
                                t,
                                "sw-remote-lan-fwd",
                                this.settings.remote_allow_lan_forwards,
                                false,
                                cx,
                                |this, _, cx| {
                                    this.settings.remote_allow_lan_forwards =
                                        !this.settings.remote_allow_lan_forwards;
                                    cx.notify();
                                },
                            ),
                        ))
                    }),
            )
            .child(group_head(
                t,
                t.tr("File inbox", "文件收件箱"),
                None,
                None,
                Some(t.tr(
                    "Streams multi-GB transfers into .part files and commits atomically after SHA-256 verification.",
                    "支持多 GB 文件流式写入 .part 临时文件，全量 SHA-256 校验通过后原子落盘。",
                )),
            ))
            .child(
                card(t, false)
                    .child(setting_row(
                        t,
                        "remote-inbox-dir",
                        flashed,
                        true,
                        t.tr("Inbox folder", "接收目录"),
                        Some("~/Downloads/Kettu Inbox"),
                        status_pill(t, PillTone::Neutral, t.tr("Default", "默认")),
                    ))
                    .child(setting_row(
                        t,
                        "remote-inbox-confirm",
                        flashed,
                        false,
                        t.tr("Confirm before saving", "接收前弹窗确认"),
                        Some(t.tr(
                            "Prompt with file name, size, and source device before writing to disk.",
                            "每次有设备发来文件前弹窗显示文件名、大小与来源设备，确认后才落盘。",
                        )),
                        switch_btn(
                            t,
                            "sw-inbox-confirm",
                            this.settings.remote_inbox_confirm,
                            false,
                            cx,
                            |this, _, cx| {
                                this.settings.remote_inbox_confirm =
                                    !this.settings.remote_inbox_confirm;
                                cx.notify();
                            },
                        ),
                    ))
                    .child(setting_row(
                        t,
                        "remote-inbox-min-free",
                        flashed,
                        false,
                        t.tr("Minimum free disk space protection", "最低剩余磁盘空间保护"),
                        Some(t.tr(
                            "Block incoming transfers if free space falls below the threshold.",
                            "可用空间低于阈值时自动拦截写入。",
                        )),
                        status_pill(t, PillTone::Neutral, "2 GB"),
                    )),
            )
            .child(group_head(
                t,
                t.tr("Permissions", "权限"),
                None,
                None,
                None,
            ))
            .child(card(t, false).child(setting_row(
                t,
                "remote-discoverable",
                flashed,
                true,
                t.tr(
                    "Discoverable by other devices on your account",
                    "允许同账号设备发现这台电脑",
                ),
                None,
                switch_btn(
                    t,
                    "sw-remote-discoverable",
                    this.settings.remote_discoverable,
                    false,
                    cx,
                    |this, _, cx| {
                        this.settings.remote_discoverable = !this.settings.remote_discoverable;
                        cx.notify();
                    },
                ),
            )));
    }

    page.child(group_head(
        t,
        t.tr("Cloud sync", "云同步"),
        None,
        None,
        None,
    ))
    .child(card(t, false).child(setting_row(
        t,
        "remote-relay-push",
        flashed,
        true,
        t.tr("Online device relay push", "在线设备中继热推"),
        Some(t.tr(
            "Push sync notifications between online paired computers over encrypted relay.",
            "已配对且在线的电脑之间直接经加密中继推送变更通知，几秒内完成对齐。",
        )),
        switch_btn(
            t,
            "sw-remote-relay-push",
            this.settings.remote_relay_push,
            false,
            cx,
            |this, _, cx| {
                this.settings.remote_relay_push = !this.settings.remote_relay_push;
                cx.notify();
            },
        ),
    )))
    .child(group_head(
        t,
        t.tr("Connected computers", "已连接的电脑"),
        Some(1),
        Some(
            secondary_btn(
                t,
                "btn-add-host-computer",
                t.tr("Add computer…", "添加电脑…"),
                Some("Add01Icon"),
                cx,
                |this, _, cx| {
                    let msg = this.theme.tr(
                        "Add computer UI placeholder.",
                        "添加电脑 UI 占位：尚未接入远程主机配对向导。",
                    );
                    this.notice(msg, cx);
                },
            )
            .into_any_element(),
        ),
        None,
    ))
    .child(card(t, false).child(nav_row(
        t,
        ("remote-this-computer", true),
        Some(icon(host_os_mark(), 16., t.c("shell-ink")).into_any_element()),
        (t.tr("This computer", "本机"), Some(&host_name)),
        Some(t.tr("Local", "本机")),
        cx,
        |this, _, cx| {
            this.settings.subpage = Some(SubPage::HostDetail);
            this.settings.scroll_epoch += 1;
            cx.notify();
        },
    )))
    .child(group_head(
        t,
        t.tr("This computer", "本机名称"),
        None,
        None,
        None,
    ))
    .child(card(t, false).child(setting_row(
        t,
        "remote-self-naming",
        flashed,
        true,
        t.tr("Name shown in sidebar", "侧边栏中的本机名称"),
        Some(t.tr(
            "Use the system hostname or a custom label.",
            "使用系统主机名或自定义名称。",
        )),
        name_seg,
    )))
}

pub(crate) fn render_agents_page(
    this: &mut Workbench,
    title_input: &Entity<InputState>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();
    let open_menu = this.settings.open_menu;

    let agents_meta: [(&'static str, &'static str, &[&str]); 3] = [
        (
            "Claude Code",
            "ClaudeMark",
            &["claude-sonnet-4-6", "claude-opus-4-6", "claude-haiku-4-5"],
        ),
        (
            "Codex",
            "CodexMark",
            &["gpt-5.3-codex", "gpt-5.4", "o4-mini"],
        ),
        (
            "OpenCode",
            "OpenCodeMark",
            &[
                "anthropic/claude-sonnet-4",
                "openai/gpt-5",
                "deepseek/deepseek-r1",
            ],
        ),
    ];

    if let Some(SubPage::AgentDetail(idx)) = this.settings.subpage {
        let safe_idx = idx.min(2);
        let (agent_name, mark, models) = agents_meta[safe_idx];
        let model_opts: Vec<(usize, &str, Option<&str>)> = models
            .iter()
            .enumerate()
            .map(|(i, m)| (i, *m, None))
            .collect();
        let chosen_model = models[this.settings.agent_model_idx[safe_idx].min(models.len() - 1)];
        let compact_pct = this.settings.agent_autocompact_pct[safe_idx];

        return col()
            .child(subpage_header(
                t,
                "back-from-agent-detail",
                t.tr("Agents", "智能体"),
                agent_name,
                t.tr(
                    "In-memory default model and context compaction threshold.",
                    "该编码智能体在本地内存会话中的默认模型与自动压缩阈值。",
                ),
                cx,
                |this, _, cx| {
                    this.settings.subpage = None;
                    this.settings.scroll_epoch += 1;
                    cx.notify();
                },
            ))
            .child(
                card(t, true)
                    .child(
                        row()
                            .p(px(16.))
                            .gap(px(12.))
                            .justify_between()
                            .child(
                                row()
                                    .gap(px(10.))
                                    .child(icon(mark, 22., t.c("shell-ink")))
                                    .child(
                                        col()
                                            .child(
                                                div()
                                                    .text_size(px(t.ui + 0.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.c("shell-strong"))
                                                    .child(agent_name),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(t.ui - 1.))
                                                    .text_color(t.c("shell-muted"))
                                                    .child(t.tr(
                                                        "Local preview profile",
                                                        "本地内存配置档案",
                                                    )),
                                            ),
                                    ),
                            )
                            .child(status_pill(
                                t,
                                PillTone::Neutral,
                                t.tr("Local preview", "本地预览"),
                            )),
                    )
                    .child(setting_row(
                        t,
                        "agent-detail-model",
                        flashed,
                        false,
                        t.tr("Default model", "默认模型"),
                        Some(t.tr(
                            "Initial model selected when opening a fresh session.",
                            "使用该智能体新建会话时默认选中的模型。",
                        )),
                        select_trigger(t, "menu-agent-model", open_menu, None, chosen_model, cx),
                    ))
                    .when(open_menu == Some("menu-agent-model"), |el| {
                        el.child(inline_select_menu(
                            t,
                            "menu-agent-model-opt",
                            this.settings.agent_model_idx[safe_idx],
                            &model_opts,
                            cx,
                            move |this, choice, _, _| {
                                this.settings.agent_model_idx[safe_idx] = choice;
                            },
                        ))
                    })
                    .child(setting_row(
                        t,
                        "agent-detail-compact",
                        flashed,
                        false,
                        t.tr("Auto-compact context at", "触发自动上下文压缩阈值"),
                        Some(t.tr(
                            "Summarize older tool output before hitting context window limits.",
                            "在接近模型上下文上限前自动摘要早期工具输出。",
                        )),
                        segmented(
                            t,
                            "seg-agent-compact",
                            compact_pct,
                            &[(75u8, "75%"), (85, "85%"), (95, "95%")],
                            cx,
                            move |this, pct, _, cx| {
                                this.settings.agent_autocompact_pct[safe_idx] = pct;
                                cx.notify();
                            },
                        ),
                    )),
            );
    }

    let default_opts: &[(usize, &str, Option<&str>)] = &[
        (0, t.tr("Ask each time", "每次询问"), None),
        (1, "Claude Code", Some("Claude Agent SDK")),
        (2, "Codex", Some("codex app-server")),
        (3, "OpenCode", Some("OpenCode Server / ACP")),
    ];
    let default_name = default_opts[this.settings.default_agent_idx.min(default_opts.len() - 1)].1;

    let (agent_count, agents_card) = if let Some(live) = &this.live {
        let list = live.agents();
        let mut card_el = card(t, false);
        if list.is_empty() {
            card_el = card_el.child(div().p(px(16.)).child(if live.agents.is_none() {
                t.tr("Detecting agents…", "正在检测智能体…")
            } else {
                t.tr("No local agents detected.", "未检测到本机智能体。")
            }));
        } else {
            for (n, agent) in list.iter().enumerate() {
                let (tone, label) = match agent.state {
                    crate::host::live::Availability::Available => {
                        (PillTone::Success, t.tr("Available", "可用"))
                    }
                    crate::host::live::Availability::Unchecked => {
                        (PillTone::Neutral, t.tr("Not checked", "尚未检查"))
                    }
                    crate::host::live::Availability::AuthRequired => {
                        (PillTone::Warning, t.tr("Sign-in required", "需要登录"))
                    }
                    crate::host::live::Availability::Missing => {
                        (PillTone::Neutral, t.tr("Not installed", "未安装"))
                    }
                    crate::host::live::Availability::Unavailable => {
                        (PillTone::Warning, t.tr("Unavailable", "不可用"))
                    }
                };
                card_el = card_el.child(
                    row()
                        .id(("local-agent", n))
                        .min_h(px(54.))
                        .px(px(16.))
                        .py(px(10.))
                        .gap(px(10.))
                        .when(n > 0, |el| {
                            el.border_t_1().border_color(t.c("border-subtle"))
                        })
                        .child(icon(
                            crate::host::live::mark(&agent.id),
                            18.,
                            t.c("shell-ink"),
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(t.ui))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-strong"))
                                .child(agent.name.clone()),
                        )
                        .child(status_pill(t, tone, label)),
                );
            }
        }
        (list.len(), card_el)
    } else {
        let mut card_el = card(t, false);
        for (idx, (name, mark, models)) in agents_meta.into_iter().enumerate() {
            let model_label = models[this.settings.agent_model_idx[idx].min(models.len() - 1)];
            card_el = card_el.child(nav_row(
                t,
                (("nav-agent-row", idx), idx == 0),
                Some(icon(mark, 18., t.c("shell-ink")).into_any_element()),
                (name, Some(model_label)),
                Some(t.tr("Configure", "配置")),
                cx,
                move |this, _, cx| {
                    this.settings.subpage = Some(SubPage::AgentDetail(idx));
                    this.settings.scroll_epoch += 1;
                    cx.notify();
                },
            ));
        }
        (3, card_el)
    };

    let light_model_seg = segmented(
        t,
        "seg-light-model",
        this.settings.light_model_mode,
        &[
            (0usize, t.tr("Auto small", "自动选小模型")),
            (1, t.tr("Session", "跟随会话")),
            (2, t.tr("Pinned", "指定模型")),
        ],
        cx,
        |this, val, _, cx| {
            this.settings.light_model_mode = val;
            cx.notify();
        },
    );

    let thinking_trans_seg = segmented(
        t,
        "seg-thinking-trans",
        this.settings.thinking_translation_mode,
        &[
            (0usize, t.tr("Follow light model", "跟随轻量任务模型")),
            (1, t.tr("Pinned", "指定模型")),
        ],
        cx,
        |this, val, _, cx| {
            this.settings.thinking_translation_mode = val;
            cx.notify();
        },
    );

    let idle_release_seg = segmented(
        t,
        "seg-idle-release",
        this.settings.idle_release_mode,
        &[
            (0usize, t.tr("Auto", "自动")),
            (1, t.tr("Custom", "自定义")),
            (2, t.tr("Never", "不释放")),
        ],
        cx,
        |this, val, _, cx| {
            this.settings.idle_release_mode = val;
            cx.notify();
        },
    );

    let title_input_box = row()
        .h(px(34.))
        .px(px(10.))
        .rounded(px(8.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(t.c("border-default"))
        .child(
            Input::new(title_input)
                .appearance(false)
                .bordered(false)
                .focus_bordered(false)
                .px_0()
                .py_0()
                .w_full()
                .text_size(px(t.ui))
                .text_color(t.c("shell-ink")),
        );

    col()
        .child(page_header(
            t,
            t.tr("Agents", "智能体"),
            t.tr(
                "An agent runs a Harness with an account profile. Add agents for the Harnesses installed on this computer.",
                "智能体用一个 Harness 和一份账号配置运行。首次启动时找到的 Harness 会自动添加，其余按需添加。",
            ),
        ))
        .child(first_group_head(
            t,
            t.tr("On this computer", "这台电脑上的"),
            Some(agent_count),
            Some(
                secondary_btn(
                    t,
                    "btn-add-agent",
                    t.tr("Add agent", "添加智能体"),
                    Some("Add01Icon"),
                    cx,
                    |this, _, cx| {
                        let msg = this.theme.tr(
                            "Add agent UI placeholder.",
                            "添加智能体 UI 占位：尚未接入多账号智能体创建弹窗。",
                        );
                        this.notice(msg, cx);
                    },
                )
                .into_any_element(),
            ),
            None,
        ))
        .child(agents_card)
        .child(group_head(
            t,
            t.tr("Sessions & runtime", "会话与运行"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "agents-defaults",
                    flashed,
                    true,
                    t.tr("Default agent", "默认智能体"),
                    Some(t.tr(
                        "Which agent New session starts with.",
                        "新建会话时默认使用的智能体。",
                    )),
                    select_trigger(
                        t,
                        "menu-default-agent",
                        open_menu,
                        None,
                        default_name,
                        cx,
                    ),
                ))
                .when(open_menu == Some("menu-default-agent"), |el| {
                    el.child(inline_select_menu(
                        t,
                        "menu-default-agent-opt",
                        this.settings.default_agent_idx,
                        default_opts,
                        cx,
                        |this, idx, _, _| {
                            this.settings.default_agent_idx = idx;
                        },
                    ))
                })
                .child(setting_row(
                    t,
                    "agents-auto-title",
                    flashed,
                    false,
                    t.tr("Write titles for new sessions", "为新会话生成标题"),
                    Some(t.tr(
                        "A small model names each session once.",
                        "由小模型为每个会话命名一次，会用掉少量智能体的套餐额度。",
                    )),
                    switch_btn(
                        t,
                        "sw-auto-titles",
                        this.settings.auto_session_titles,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.auto_session_titles = !this.settings.auto_session_titles;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "agents-prompt-suggestions",
                    flashed,
                    false,
                    t.tr("Suggest the next message", "建议下一条消息"),
                    Some(t.tr(
                        "After a turn, the empty message box shows what you might say next; Tab fills it in.",
                        "一轮结束后，空着的输入框显示你接下来可能要说的话，按 Tab 填入。",
                    )),
                    switch_btn(
                        t,
                        "sw-prompt-suggest",
                        this.settings.prompt_suggestions,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.prompt_suggestions = !this.settings.prompt_suggestions;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "agents-light-model",
                    flashed,
                    false,
                    t.tr("Model for light tasks", "轻量任务的模型"),
                    Some(t.tr(
                        "Used for titles, branch names, commit messages, and thinking translations.",
                        "用来写标题、分支名、提交信息、问题报告草稿和思考翻译。",
                    )),
                    light_model_seg,
                ))
                .child(setting_row(
                    t,
                    "agents-localize-titles",
                    flashed,
                    false,
                    t.tr(
                        "Auto-localize upstream English titles",
                        "自动本地化上游英文标题",
                    ),
                    Some(t.tr(
                        "Translate English titles pushed by upstream harnesses using the light model without overwriting manual renames.",
                        "中文界面下，对上游推送的英文会话标题按需调用轻量模型本地化，不覆盖手动重命名。",
                    )),
                    switch_btn(
                        t,
                        "sw-localize-titles",
                        this.settings.localize_upstream_titles,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.localize_upstream_titles =
                                !this.settings.localize_upstream_titles;
                            cx.notify();
                        },
                    ),
                ))
                .when(this.settings.auto_session_titles, |el| {
                    el.child(setting_block_row(
                        t,
                        ("agents-title-rules", flashed, false),
                        (
                            t.tr(
                                "Session title naming constraints (optional)",
                                "会话标题命名约束（可选）",
                            ),
                            Some(t.tr(
                                "Leave empty to keep the default prompt.",
                                "留空时保持默认提示词不变；填写后附加到轻量模型的标题提示词中。",
                            )),
                        ),
                        None,
                        title_input_box,
                    ))
                })
                .child(setting_row(
                    t,
                    "agents-thinking-translation",
                    flashed,
                    false,
                    t.tr("Thinking translation model", "思考翻译模型"),
                    Some(t.tr(
                        "Model used to translate thinking summaries. Defaults to the light tasks model.",
                        "用于翻译思考摘要的模型。默认跟随轻量任务模型。",
                    )),
                    thinking_trans_seg,
                )),
        )
        .child(group_head(
            t,
            t.tr("Idle sessions", "空闲会话"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(setting_row(
            t,
            "agents-idle-release",
            flashed,
            true,
            t.tr("Release idle session agents", "释放空闲会话的智能体"),
            Some(t.tr(
                "Stop idle agent processes to save memory and resume them on your next message.",
                "释放会结束空闲会话的智能体进程来省内存，下次发消息时接回。",
            )),
            idle_release_seg,
        )))
        .child(group_head(
            t,
            t.tr("Sessions agents start", "智能体开的会话"),
            None,
            None,
            Some(t.tr(
                "Optional guardrails for sub-sessions started by agents (empty = unlimited).",
                "默认不限制，按需填写防跑飞上限；留空表示无限制。",
            )),
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "agents-started-working",
                    flashed,
                    true,
                    t.tr("Max concurrent working", "同时工作的个数"),
                    Some(t.tr(
                        "Maximum sub-sessions working at once per parent session.",
                        "一个会话的智能体开的会话里，最多几个同时在工作。",
                    )),
                    status_pill(t, PillTone::Neutral, t.tr("Unlimited", "无限制")),
                ))
                .child(setting_row(
                    t,
                    "agents-started-reports",
                    flashed,
                    false,
                    t.tr("Reports per user message", "每条消息后的回报次数"),
                    Some(t.tr(
                        "How many times child session reports can wake the parent per message.",
                        "你在一个会话里发消息后，它开的会话的回报最多唤醒它几次。",
                    )),
                    status_pill(t, PillTone::Neutral, t.tr("Unlimited", "无限制")),
                ))
                .child(setting_row(
                    t,
                    "agents-started-unarchived",
                    flashed,
                    false,
                    t.tr("Max unarchived sub-sessions", "未归档的子会话数"),
                    Some(t.tr(
                        "Maximum unarchived child sessions kept under one parent session.",
                        "一个父会话下最多同时保留几个未归档的子会话。",
                    )),
                    status_pill(t, PillTone::Neutral, t.tr("Unlimited", "无限制")),
                ))
                .child(setting_row(
                    t,
                    "agents-auto-archive",
                    flashed,
                    false,
                    t.tr("Allow agents to archive sessions", "允许智能体归档会话"),
                    Some(t.tr(
                        "On by default. Grants agents permission to archive completed sessions when appropriate.",
                        "默认开启。授予智能体按需归档已完成会话的权限；关闭后禁止智能体归档普通会话。",
                    )),
                    switch_btn(
                        t,
                        "sw-auto-archive-sessions",
                        this.settings.auto_archive_finished_sessions,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.auto_archive_finished_sessions =
                                !this.settings.auto_archive_finished_sessions;
                            cx.notify();
                        },
                    ),
                )),
        )
        .child(group_head(
            t,
            t.tr("Custom commands", "自定义命令"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(setting_row(
            t,
            "agents-user-commands",
            flashed,
            true,
            t.tr("Custom slash commands", "自定义命令"),
            Some(t.tr(
                "Markdown slash commands from this computer's Kettu commands folder.",
                "来自本机 Kettu 命令文件夹的 Markdown 斜杠命令。",
            )),
            status_pill(t, PillTone::Neutral, t.tr("0 commands", "0 条命令")),
        )))
        .child(group_head(
            t,
            t.tr("Limits", "限额"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "agents-backup-limit",
                    flashed,
                    true,
                    t.tr("Continue after a plan limit resets", "套餐限额重置后自动继续"),
                    Some(t.tr(
                        "A session stopped by a used-up plan window carries on by itself when the window resets.",
                        "被套餐限额停下的会话，在窗口重置后自己接着做。",
                    )),
                    switch_btn(
                        t,
                        "sw-backup-limit",
                        this.settings.plan_limit_fallback,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.plan_limit_fallback = !this.settings.plan_limit_fallback;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "agents-auto-switch-account",
                    flashed,
                    false,
                    t.tr(
                        "Auto-switch to backup account on limit",
                        "遇限额自动切换同模型备用账号",
                    ),
                    Some(t.tr(
                        "Off by default. Handoff automatically to a ready backup account on the same harness supporting the same model ID.",
                        "默认关闭。触发套餐限额时，仅限同 Harness 且支持相同模型 ID 的就绪备用账号自动接力。",
                    )),
                    switch_btn(
                        t,
                        "sw-auto-switch-limit",
                        this.settings.auto_switch_account_on_limit,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.auto_switch_account_on_limit =
                                !this.settings.auto_switch_account_on_limit;
                            cx.notify();
                        },
                    ),
                )),
        )
}

pub(crate) fn render_roles_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let templates: &[(&str, &str, &str, &str)] = &[
        (
            "Code Reviewer",
            "代码审查员",
            "Strict code review focusing on correctness, edge cases, security, and maintainability.",
            "聚焦正确性、边界条件、安全与可维护性的严格代码审查。",
        ),
        (
            "Architecture Review",
            "架构评审",
            "Evaluate system design, module boundaries, trade-offs, and failure modes.",
            "评估系统架构设计、模块边界、权衡取舍与故障模式。",
        ),
        (
            "Technical Translator",
            "技术翻译官",
            "Accurate, idiomatic translation of docs, UI copy, and release notes.",
            "准确地道的技术文档、界面文案与发布说明翻译。",
        ),
    ];

    let role_count = this.settings.custom_roles.len();
    let mut roles_card = card(t, false);
    if role_count == 0 {
        roles_card = empty_state_card(
            t,
            "UserStar01Icon",
            t.tr("No custom roles", "暂无自定义角色"),
            t.tr(
                "Add one of the starter templates below to test in-memory role management.",
                "可从下方预设模板添加角色，在当前内存会话中管理自定义角色。",
            ),
            None,
        );
    } else {
        for (idx, (en_name, zh_name, en_desc, zh_desc)) in
            this.settings.custom_roles.clone().into_iter().enumerate()
        {
            roles_card = roles_card.child(
                row()
                    .min_h(px(58.))
                    .py(px(10.))
                    .pl(px(16.))
                    .pr(px(12.))
                    .gap(px(12.))
                    .justify_between()
                    .when(idx > 0, |el| {
                        el.border_t_1().border_color(t.c("border-subtle"))
                    })
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(10.))
                            .child(icon("UserStar01Icon", 16., t.c("control-on")))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(t.ui))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("shell-ink"))
                                            .child(SharedString::from(
                                                t.tr(&en_name, &zh_name).to_owned(),
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(t.ui - 1.))
                                            .text_color(t.c("shell-muted"))
                                            .child(SharedString::from(
                                                t.tr(&en_desc, &zh_desc).to_owned(),
                                            )),
                                    ),
                            ),
                    )
                    .child(ghost_btn(
                        t,
                        ("btn-del-role", idx),
                        t.tr("Remove", "移除"),
                        cx,
                        move |this, _, cx| {
                            if idx < this.settings.custom_roles.len() {
                                this.settings.custom_roles.remove(idx);
                                cx.notify();
                            }
                        },
                    )),
            );
        }
    }

    let mut tpl_card = card(t, false);
    for (idx, (en_n, zh_n, en_d, zh_d)) in templates.iter().copied().enumerate() {
        let already = this
            .settings
            .custom_roles
            .iter()
            .any(|(en, _, _, _)| en == en_n);
        tpl_card = tpl_card.child(
            row()
                .min_h(px(56.))
                .py(px(10.))
                .pl(px(16.))
                .pr(px(12.))
                .gap(px(12.))
                .justify_between()
                .when(idx > 0, |el| {
                    el.border_t_1().border_color(t.c("border-subtle"))
                })
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(t.ui))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-ink"))
                                .child(t.tr(en_n, zh_n)),
                        )
                        .child(
                            div()
                                .text_size(px(t.ui - 1.))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr(en_d, zh_d)),
                        ),
                )
                .child(if already {
                    status_pill(t, PillTone::Accent, t.tr("Added", "已添加")).into_any_element()
                } else {
                    secondary_btn(
                        t,
                        ("btn-add-tpl-role", idx),
                        t.tr("Add role", "添加角色"),
                        Some("Add01Icon"),
                        cx,
                        move |this, _, cx| {
                            this.settings.custom_roles.push((
                                en_n.to_owned(),
                                zh_n.to_owned(),
                                en_d.to_owned(),
                                zh_d.to_owned(),
                            ));
                            cx.notify();
                        },
                    )
                    .into_any_element()
                }),
        );
    }

    col()
        .child(
            row()
                .justify_between()
                .items_start()
                .gap(px(12.))
                .child(page_header(
                    t,
                    t.tr("Roles", "角色"),
                    t.tr(
                        "Reusable role profiles with instructions, suggested agent/model, and optional Skills or MCP dependencies.",
                        "可复用的角色身份配置，包含专属指令、推荐智能体/模型以及可选依赖的 Skills 与 MCP。",
                    ),
                ))
                .child(
                    row()
                        .gap(px(8.))
                        .flex_shrink_0()
                        .child(secondary_btn(
                            t,
                            "btn-roles-open-folder",
                            t.tr("Open folder", "打开文件夹"),
                            Some("Folder01Icon"),
                            cx,
                            |this, _, cx| {
                                let msg = this.theme.tr(
                                    "Roles folder UI placeholder (marketplace/roles/*.md).",
                                    "角色目录 UI 占位（marketplace/roles/*.md）。",
                                );
                                this.notice(msg, cx);
                            },
                        ))
                        .child(primary_btn(
                            t,
                            "btn-roles-new",
                            t.tr("New role", "新建角色"),
                            Some("Add01Icon"),
                            cx,
                            |this, _, cx| {
                                let msg = this.theme.tr(
                                    "Role editor UI placeholder — pick a starter template below.",
                                    "角色编辑器 UI 占位，可先从下方常用模板添加。",
                                );
                                this.notice(msg, cx);
                            },
                        )),
                ),
        )
        .child(first_group_head(
            t,
            t.tr("Custom roles", "自定义角色"),
            Some(role_count),
            None,
            Some(t.tr(
                "Saved as Markdown files in marketplace/roles/*.md and synced across devices.",
                "以 Markdown 文件保存在本机 marketplace/roles/*.md 中，支持通过云同步在多设备间同步。",
            )),
        ))
        .child(roles_card)
        .child(group_head(
            t,
            t.tr("Starter templates", "常用模板"),
            None,
            None,
            None,
        ))
        .child(tpl_card)
        .child(group_head(
            t,
            t.tr("Roles from plugins", "来自插件的角色"),
            Some(0),
            None,
            Some(t.tr(
                "Read-only roles provided by installed Marketplace plugins. Copy as custom to edit.",
                "由已安装的市场插件提供的只读角色。点击「复制为自定义」即可基于它创建可编辑副本。",
            )),
        ))
        .child(empty_state_card(
            t,
            "PackageIcon",
            t.tr("No plugin roles installed", "当前没有来自已安装插件的角色"),
            t.tr(
                "Install plugins from Marketplace to discover shared agent roles.",
                "从市场安装插件后，插件附带的只读角色将列在这里。",
            ),
            None,
        ))
}

pub(crate) fn render_harnesses_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let items: &[(&str, &str, &str, &str)] = &[
        (
            "Claude Agent SDK",
            "ClaudeMark",
            "Runtime SDK · on-demand data folder install",
            "运行时 SDK · 首次使用时安装于数据目录",
        ),
        (
            "Codex app-server",
            "CodexMark",
            "JSON-RPC over user's local `codex` binary",
            "驱动用户本机 `codex app-server` 进程",
        ),
        (
            "OpenCode Server",
            "OpenCodeMark",
            "HTTP server interface with ACP v1 fallback",
            "原生服务端接口，支持 ACP v1 自动回退",
        ),
        (
            "Pi Coding Agent",
            "PackageIcon",
            "Direct RPC mode over stdio",
            "通过标准输入输出直连 Pi RPC 模式",
        ),
        (
            "Cline SDK / ACP",
            "PackageIcon",
            "@cline/sdk host process with `cline --acp` fallback",
            "独立子进程加载 @cline/sdk，兼容 `cline --acp`",
        ),
        (
            "Generic ACP Bridge",
            "PlugSocketIcon",
            "@agentclientprotocol/sdk v1 unstable schema",
            "通用 Agent Client Protocol v1 协议接入",
        ),
    ];

    if let Some(SubPage::HarnessDetail(idx)) = this.settings.subpage {
        let flashed = this.settings.row_state();
        let safe = idx.min(items.len() - 1);
        let (name, mark_name, en_proto, zh_proto) = items[safe];
        let enabled = this.settings.harness_enabled[safe];

        return col()
            .child(subpage_header(
                t,
                "back-from-harness",
                t.tr("Harnesses", "Harness"),
                name,
                t.tr(en_proto, zh_proto),
                cx,
                |this, _, cx| {
                    this.settings.subpage = None;
                    this.settings.scroll_epoch += 1;
                    cx.notify();
                },
            ))
            .child(
                card(t, true)
                    .child(
                        row()
                            .px(px(16.))
                            .py(px(12.))
                            .gap(px(10.))
                            .child(icon(mark_name, 20., t.c("shell-ink")))
                            .child(
                                div()
                                    .text_size(px(t.ui))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.c("shell-strong"))
                                    .child(name),
                            ),
                    )
                    .child(setting_row(
                        t,
                        "harness-enable-row",
                        flashed,
                        false,
                        t.tr("Enable harness in agent picker", "在智能体选择器中启用"),
                        Some(t.tr(
                            "Allow new sessions to target this protocol bridge.",
                            "允许新建会话选择并调用此协议驱动桥。",
                        )),
                        switch_btn(
                            t,
                            "sw-harness-detail",
                            enabled,
                            false,
                            cx,
                            move |this, _, cx| {
                                this.settings.harness_enabled[safe] =
                                    !this.settings.harness_enabled[safe];
                                cx.notify();
                            },
                        ),
                    ))
                    .child(setting_row(
                        t,
                        "harness-host-status",
                        flashed,
                        false,
                        t.tr("Host binary probe", "本机可执行文件探测"),
                        Some(t.tr(
                            "Skipped in isolated GPUI mode — no child processes spawned.",
                            "本地隔离阶段不启动子进程探测真实 CLI 版本。",
                        )),
                        status_pill(t, PillTone::Neutral, t.tr("Isolated", "隔离模式")),
                    )),
            );
    }

    let (installed_count, missing_count, installed_card, missing_card) =
        if let Some(live) = &this.live {
            let mut inst = card(t, false);
            let mut miss = card(t, false);
            let mut inst_n = 0usize;
            let mut miss_n = 0usize;
            for agent in live.agents() {
                let is_missing = matches!(agent.state, crate::host::live::Availability::Missing);
                let (tone, badge) = match agent.state {
                    crate::host::live::Availability::Available => {
                        (PillTone::Success, t.tr("Installed", "已安装"))
                    }
                    crate::host::live::Availability::AuthRequired => {
                        (PillTone::Warning, t.tr("Sign-in required", "需要登录"))
                    }
                    crate::host::live::Availability::Unchecked => {
                        (PillTone::Neutral, t.tr("Not checked", "尚未检查"))
                    }
                    crate::host::live::Availability::Unavailable => {
                        (PillTone::Warning, t.tr("Unavailable", "不可用"))
                    }
                    crate::host::live::Availability::Missing => {
                        (PillTone::Neutral, t.tr("Not installed", "未安装"))
                    }
                };
                let entry = row()
                    .min_h(px(54.))
                    .px(px(16.))
                    .py(px(10.))
                    .gap(px(10.))
                    .when(
                        (is_missing && miss_n > 0) || (!is_missing && inst_n > 0),
                        |el| el.border_t_1().border_color(t.c("border-subtle")),
                    )
                    .child(icon(
                        crate::host::live::mark(&agent.id),
                        18.,
                        t.c("shell-ink"),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.ui))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("shell-strong"))
                            .child(agent.name.clone()),
                    )
                    .child(status_pill(t, tone, badge));
                if is_missing {
                    miss = miss.child(entry);
                    miss_n += 1;
                } else {
                    inst = inst.child(entry);
                    inst_n += 1;
                }
            }
            if inst_n == 0 {
                inst = inst.child(div().p(px(16.)).child(if live.agents.is_none() {
                    t.tr("Detecting harnesses…", "正在检测 Harness…")
                } else {
                    t.tr("No harnesses detected yet.", "尚未检测到已安装的 Harness。")
                }));
            }
            (inst_n, miss_n, inst, miss)
        } else {
            let mut inst = card(t, false);
            let mut miss = card(t, false);
            let mut inst_n = 0usize;
            let mut miss_n = 0usize;
            for (idx, (name, glyph, en_p, zh_p)) in items.iter().copied().enumerate() {
                let enabled = this.settings.harness_enabled[idx];
                let entry = nav_row(
                    t,
                    (
                        ("harness-card", idx),
                        if enabled { inst_n == 0 } else { miss_n == 0 },
                    ),
                    Some(icon(glyph, 18., t.c("shell-ink")).into_any_element()),
                    (name, Some(t.tr(en_p, zh_p))),
                    Some(if enabled {
                        t.tr("Installed", "已安装")
                    } else {
                        t.tr("Not installed", "未安装")
                    }),
                    cx,
                    move |this, _, cx| {
                        this.settings.subpage = Some(SubPage::HarnessDetail(idx));
                        this.settings.scroll_epoch += 1;
                        cx.notify();
                    },
                );
                if enabled {
                    inst = inst.child(entry);
                    inst_n += 1;
                } else {
                    miss = miss.child(entry);
                    miss_n += 1;
                }
            }
            (inst_n, miss_n, inst, miss)
        };

    col()
        .child(page_header(
            t,
            t.tr("Harnesses", "Harness"),
            t.tr(
                "Programs that agents run on: Claude Code, Codex, and more. Kettu uses what is installed on your computer first, or installs one for you.",
                "智能体跑在上面的程序：Claude Code、Codex 等。Kettu 先用你电脑上装好的，没有时再替你装一份。",
            ),
        ))
        .child(first_group_head(
            t,
            t.tr("Installed", "已安装"),
            Some(installed_count),
            Some(
                secondary_btn(
                    t,
                    "btn-reload-env",
                    t.tr("Reload environment", "重新加载环境"),
                    Some("RefreshIcon"),
                    cx,
                    |this, _, cx| {
                        let msg = this.theme.tr(
                            "Environment reload UI placeholder.",
                            "重新加载环境 UI 占位。",
                        );
                        this.notice(msg, cx);
                    },
                )
                .into_any_element(),
            ),
            None,
        ))
        .child(installed_card)
        .when(missing_count > 0, |el| {
            el.child(group_head(
                t,
                t.tr("Not installed", "未安装"),
                Some(missing_count),
                None,
                None,
            ))
            .child(missing_card)
        })
        .child(
            div()
                .mt(px(14.))
                .px(px(4.))
                .text_size(px(t.ui - 1.))
                .text_color(t.c("shell-faint"))
                .child(t.tr(
                    "Environment inherited from Kettu launch shell.",
                    "环境继承自 Kettu 的启动方式。",
                )),
        )
}

pub(crate) fn render_providers_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let presets = [
        ("Anthropic", "https://api.anthropic.com/v1"),
        ("OpenAI", "https://api.openai.com/v1"),
        ("OpenRouter", "https://openrouter.ai/api/v1"),
        ("DeepSeek", "https://api.deepseek.com/v1"),
        (
            "Google Gemini",
            "https://generativelanguage.googleapis.com/v1beta",
        ),
        ("Ollama (Local)", "http://127.0.0.1:11434/v1"),
    ];

    let mut list = card(t, false);
    for (idx, (name, endpoint)) in presets.into_iter().enumerate() {
        list = list.child(
            row()
                .min_h(px(56.))
                .py(px(10.))
                .pl(px(16.))
                .pr(px(12.))
                .gap(px(12.))
                .justify_between()
                .when(idx > 0, |el| {
                    el.border_t_1().border_color(t.c("border-subtle"))
                })
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(t.ui))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-ink"))
                                .child(name),
                        )
                        .child(
                            div()
                                .font_family("JetBrains Mono")
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("shell-muted"))
                                .child(endpoint),
                        ),
                )
                .child(
                    row()
                        .gap(px(8.))
                        .child(status_pill(
                            t,
                            PillTone::Neutral,
                            t.tr("Not added", "未添加"),
                        ))
                        .child(secondary_btn(
                            t,
                            ("btn-provider-connect", idx),
                            t.tr("Add", "添加"),
                            Some("Add01Icon"),
                            cx,
                            move |this, _, cx| {
                                let msg = if this.theme.zh {
                                    format!("添加 {name} 模型 API（UI 占位：尚未接入密钥存储）")
                                } else {
                                    format!("Add {name} provider (UI placeholder)")
                                };
                                this.notice(msg, cx);
                            },
                        )),
                ),
        );
    }

    col()
        .child(
            row()
                .justify_between()
                .items_start()
                .gap(px(12.))
                .child(page_header(
                    t,
                    t.tr("Model providers", "模型 API"),
                    t.tr(
                        "Third-party APIs and local proxies live here. Turn one on in an agent and its models appear in the model menu.",
                        "第三方 API 和本机反代都在这里。在智能体里打开后，它的模型就出现在模型菜单里。",
                    ),
                ))
                .child(primary_btn(
                    t,
                    "btn-add-provider-top",
                    t.tr("Add", "添加"),
                    Some("Add01Icon"),
                    cx,
                    |this, _, cx| {
                        let msg = this.theme.tr(
                            "Add model provider dialog UI placeholder.",
                            "添加模型 API 弹窗 UI 占位。",
                        );
                        this.notice(msg, cx);
                    },
                )),
        )
        .child(empty_state_card(
            t,
            "PlugSocketIcon",
            t.tr("No model providers added yet", "还没有添加模型 API"),
            t.tr(
                "Pick a preset below or add a custom OpenAI / Anthropic compatible endpoint.",
                "选择下方预设快速添加，或自定义 OpenAI / Anthropic 兼容协议端点。",
            ),
            None,
        ))
        .child(group_head(
            t,
            t.tr("Quick start presets", "快速添加预设"),
            None,
            None,
            None,
        ))
        .child(list)
}

pub(crate) fn render_memory_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();

    col()
        .child(page_header(
            t,
            t.tr("Memory", "记忆"),
            t.tr(
                "What agents remember about you and each project, stored on this computer and shared across agents.",
                "智能体记下的关于你和各个项目的事，存在这台电脑上，交给每个智能体。",
            ),
        ))
        .child(
            card(t, true)
                .child(setting_row(
                    t,
                    "memory-layers",
                    flashed,
                    true,
                    t.tr("Use memory", "使用记忆"),
                    Some(if this.settings.memory_enabled {
                        t.tr(
                            "Each agent gets memory when starting a session and can write to it. Harness built-in memory is turned off in Kettu sessions.",
                            "打开时，每个智能体开会话都会拿到记忆，也能往里记。在 Kettu 的会话里，Harness 自己的记忆会关掉。",
                        )
                    } else {
                        t.tr(
                            "Off: agents fall back to their own harness memory.",
                            "已关上：各智能体回到自己原来的记忆，由各自的 Harness 保存。",
                        )
                    }),
                    switch_btn(
                        t,
                        "sw-mem-enabled",
                        this.settings.memory_enabled,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.memory_enabled = !this.settings.memory_enabled;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "memory-bot-enabled",
                    flashed,
                    false,
                    t.tr("Bot memory", "Bot 记忆"),
                    Some(if this.settings.bot_memory_enabled {
                        t.tr(
                            "Bots keep and read/write their own independent Bot memory layer across chats and CLIs.",
                            "Bot 在各对话与不同 CLI 间保留并读写自己独立的 Bot 记忆层。",
                        )
                    } else {
                        t.tr(
                            "Off: Bots do not read or write their Bot memory layer.",
                            "已关上：Bot 不再读取或写入自己的 Bot 记忆层。",
                        )
                    }),
                    switch_btn(
                        t,
                        "sw-mem-bot",
                        this.settings.bot_memory_enabled,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.bot_memory_enabled = !this.settings.bot_memory_enabled;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "memory-provider",
                    flashed,
                    false,
                    t.tr("Memory provider", "记忆提供方"),
                    Some(t.tr(
                        "Using Kettu built-in (Markdown files). Install a plugin to connect an external memory service.",
                        "当前使用 Kettu 内置（Markdown 文件）。安装插件可接入外部记忆服务。",
                    )),
                    row()
                        .gap(px(8.))
                        .child(status_pill(
                            t,
                            PillTone::Accent,
                            t.tr("Built-in Markdown", "内置（本地 Markdown）"),
                        ))
                        .child(secondary_btn(
                            t,
                            "btn-memory-plugins",
                            t.tr("Browse plugins", "浏览记忆插件"),
                            Some("ArrowUpRight01Icon"),
                            cx,
                            |this, window, cx| {
                                this.close_settings(window, cx);
                                this.navigate(Page::Marketplace, window, cx);
                            },
                        )),
                )),
        )
        .child(group_head(
            t,
            t.tr("Global", "全局"),
            Some(0),
            Some(
                secondary_btn(
                    t,
                    "btn-add-global-mem",
                    t.tr("Add", "添加"),
                    Some("Add01Icon"),
                    cx,
                    |this, _, cx| {
                        let msg = this.theme.tr(
                            "Memory editor UI placeholder.",
                            "添加记忆 UI 占位：尚未接入本机记忆存储服务。",
                        );
                        this.notice(msg, cx);
                    },
                )
                .into_any_element(),
            ),
            None,
        ))
        .child(empty_state_card(
            t,
            "Notebook01Icon",
            t.tr("Nothing in global memory yet", "全局记忆里还没有内容"),
            t.tr(
                "Agents note things about you as they work and ask first. You can also add entries yourself.",
                "智能体会在工作中记下关于你的事，记之前会先问你。你也可以自己添加。",
            ),
            None,
        ))
        .child(group_head(
            t,
            t.tr("Project", "项目"),
            Some(0),
            Some(
                status_pill(t, PillTone::Neutral, t.tr("All projects", "全部项目"))
                    .into_any_element(),
            ),
            None,
        ))
        .child(empty_state_card(
            t,
            "Notebook01Icon",
            t.tr("Nothing in project memory yet", "项目记忆里还没有内容"),
            t.tr(
                "Agents note how to run a project, pitfalls, and decisions as they work. You can also add entries yourself.",
                "智能体会在工作中记下怎么运行它、踩过的坑和做过的决定。你也可以自己添加。",
            ),
            None,
        ))
}

pub(crate) fn render_workflows_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();

    let steps_seg = segmented(
        t,
        "seg-wf-steps",
        this.settings.workflows_max_steps,
        &[(1u8, "1"), (2, "2"), (3, "3"), (4, "4")],
        cx,
        |this, val, _, cx| {
            this.settings.workflows_max_steps = val;
            cx.notify();
        },
    );

    let step_agent_seg = segmented(
        t,
        "seg-wf-step-agent",
        this.settings.workflows_default_step_agent,
        &[
            (0usize, t.tr("Auto", "自动挑选")),
            (1, t.tr("Follow session", "跟随发起会话")),
            (2, t.tr("Pinned", "固定指定")),
        ],
        cx,
        |this, val, _, cx| {
            this.settings.workflows_default_step_agent = val;
            cx.notify();
        },
    );

    let auto_agents: [(&str, &str, bool); 3] = [
        ("ClaudeMark", "Claude Code", true),
        ("CodexMark", "Codex", true),
        ("OpenCodeMark", "OpenCode", false),
    ];
    let mut auto_card = card(t, false).child(setting_row(
        t,
        "workflows-auto-pool",
        flashed,
        true,
        t.tr("Auto default model pool", "Auto 默认候选模型池"),
        Some(t.tr(
            "Restrict Auto mode to specific Agent + Model pairs. Currently all models of enabled agents are allowed.",
            "限定 Auto 模式仅从指定的 Agent + Model 组合中挑选。当前已允许智能体的全部模型。",
        )),
        secondary_btn(
            t,
            "btn-wf-auto-pool",
            t.tr("Configure…", "配置候选…"),
            None,
            cx,
            |this, _, cx| {
                let msg = this.theme.tr(
                    "Auto model pool picker UI placeholder.",
                    "Auto 候选模型池 UI 占位。",
                );
                this.notice(msg, cx);
            },
        ),
    ));
    for (idx, (mark, name, default_on)) in auto_agents.into_iter().enumerate() {
        auto_card = auto_card.child(setting_row(
            t,
            match idx {
                0 => "workflows-auto-0",
                1 => "workflows-auto-1",
                _ => "workflows-auto-2",
            },
            flashed,
            false,
            name,
            Some(if default_on {
                t.tr(
                    "Available for Auto step selection.",
                    "参与 Auto 步骤自动分配。",
                )
            } else {
                t.tr(
                    "Off by default: billed per token via API key.",
                    "默认关：按 token 付费。",
                )
            }),
            row()
                .gap(px(10.))
                .child(icon(mark, 16., t.c("shell-ink")))
                .child(switch_btn(
                    t,
                    ("sw-wf-auto-agent", idx),
                    this.settings.workflows_auto_agents[idx],
                    false,
                    cx,
                    move |this, _, cx| {
                        this.settings.workflows_auto_agents[idx] =
                            !this.settings.workflows_auto_agents[idx];
                        cx.notify();
                    },
                )),
        ));
    }

    col()
        .child(page_header(
            t,
            t.tr("Workflows", "工作流"),
            t.tr(
                "Whether agents can start workflows, how steps run, and which agents Auto can pick.",
                "智能体能不能发起工作流、步骤怎么跑，以及 Auto 能选哪些智能体。",
            ),
        ))
        .child(first_group_head(
            t,
            t.tr("Workflows", "工作流"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "workflows-skills",
                    flashed,
                    true,
                    t.tr("Enable workflows", "启用工作流功能"),
                    Some(t.tr(
                        "Expose workflow entry points, tools, and built-in kettu-workflows skill in normal sessions.",
                        "在普通会话中开放工作流入口、工具与内置 kettu-workflows 技能。关闭后仍可查看历史任务。",
                    )),
                    switch_btn(
                        t,
                        "sw-wf-enabled",
                        this.settings.workflows_enabled,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.workflows_enabled = !this.settings.workflows_enabled;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "workflows-suggest",
                    flashed,
                    false,
                    t.tr("Let agents suggest workflows", "智能体能建议工作流"),
                    Some(t.tr(
                        "Agents propose a workflow when a task calls for one and start only after you confirm.",
                        "在普通会话里，智能体觉得这件事需要工作流时会提出来，你确认后才开始。",
                    )),
                    switch_btn(
                        t,
                        "sw-wf-suggest",
                        this.settings.workflows_suggest,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.workflows_suggest = !this.settings.workflows_suggest;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "workflows-steps",
                    flashed,
                    false,
                    t.tr("Steps working at once", "同时进行的步骤"),
                    Some(t.tr(
                        "Across all workflow runs on this computer; your own sessions do not count.",
                        "这台电脑上所有需求合起来算。一条需求最多同时做 3 步，多的排队。",
                    )),
                    steps_seg,
                ))
                .child(setting_row(
                    t,
                    "workflows-default-agent",
                    flashed,
                    false,
                    t.tr("Default step agent", "步骤默认智能体"),
                    Some(t.tr(
                        "Applies to workflow steps that do not pin an explicit agent or role.",
                        "作用于工作流中未显式固定节点的步骤。已固定智能体或角色的步骤优先按节点配置执行。",
                    )),
                    step_agent_seg,
                ))
                .child(setting_row(
                    t,
                    "workflows-custom-models",
                    flashed,
                    false,
                    t.tr("Custom / relay models", "自定义 / 中转模型管理"),
                    Some(t.tr(
                        "Save frequently used custom model IDs per agent with Fast / Balanced / Strong tiers.",
                        "按智能体保存常用自定义模型 ID，并可标注 Fast / Balanced / Strong 档位供 Auto 参考。",
                    )),
                    status_pill(t, PillTone::Neutral, t.tr("0 saved", "尚未保存")),
                )),
        )
        .child(group_head(
            t,
            t.tr("Agents Auto can pick", "Auto 能选的智能体"),
            None,
            None,
            Some(t.tr(
                "When a step is set to Auto, the agent hands off to one of these along with model and effort.",
                "步骤是 Auto 时，交棒给它的智能体从这些里选一个，连同模型和推理强度。",
            )),
        ))
        .child(auto_card)
}

pub(crate) fn render_bots_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();

    let conc_seg = segmented(
        t,
        "seg-bot-conc",
        this.settings.bot_concurrency,
        &[
            (0u8, t.tr("Unlimited", "无限制")),
            (1, "1"),
            (2, "2"),
            (4, "4"),
        ],
        cx,
        |this, val, _, cx| {
            this.settings.bot_concurrency = val;
            cx.notify();
        },
    );

    col()
        .child(page_header(
            t,
            "Bots",
            t.tr(
                "Bots on this computer and the work sessions they run.",
                "这台电脑上的 Bot，以及它们开的工作会话。",
            ),
        ))
        .child(first_group_head(
            t,
            t.tr("Bots on this computer", "这台电脑上的 Bot"),
            None,
            None,
            Some(t.tr(
                "Optional guardrails apply across all Bots on this computer.",
                "可选防跑飞限额对这台电脑上所有 Bot 共同生效。",
            )),
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "bots-open-board",
                    flashed,
                    true,
                    t.tr("Manage Bots", "管理 Bots"),
                    Some(t.tr(
                        "Create long-lived Bots to coordinate projects and connect Telegram, Feishu, GitHub, and routines.",
                        "创建常驻 Bot 统筹项目，并接入 Telegram、飞书、GitHub 与定时任务。",
                    )),
                    secondary_btn(
                        t,
                        "btn-open-bots",
                        t.tr("Open Bots", "打开 Bots"),
                        Some("ArrowUpRight01Icon"),
                        cx,
                        |this, window, cx| {
                            this.close_settings(window, cx);
                            this.navigate(Page::Bots, window, cx);
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "bots-autonomy",
                    flashed,
                    false,
                    t.tr("Concurrent Bot sessions", "同时工作的 Bot 会话"),
                    Some(t.tr(
                        "Maximum work sessions all Bots on this computer may run at once.",
                        "这台电脑上所有 Bot 合起来最多同时运行多少个工作会话。",
                    )),
                    conc_seg,
                ))
                .child(setting_row(
                    t,
                    "bots-handoff",
                    flashed,
                    false,
                    t.tr("Let agents hand off work to Bots", "智能体能把活交接给 Bot"),
                    Some(t.tr(
                        "Allow agents in normal sessions to call handoff_to_bot to delegate tasks to your Bots.",
                        "允许普通会话里的智能体调用 handoff_to_bot 把任务委派给你的 Bot。",
                    )),
                    switch_btn(
                        t,
                        "sw-bot-handoff",
                        this.settings.bot_handoff_blocked,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.bot_handoff_blocked = !this.settings.bot_handoff_blocked;
                            cx.notify();
                        },
                    ),
                )),
        )
        .child(group_head(
            t,
            t.tr("Work sessions", "工作会话"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(setting_row(
            t,
            "bots-auto-archive",
            flashed,
            true,
            t.tr(
                "Auto-archive finished Bot work sessions",
                "自动归档已完成的 Bot 工作会话",
            ),
            Some(t.tr(
                "Off by default. Keep finished Bot work sessions marked as done in the sidebar for manual archiving.",
                "默认关闭。关闭后已完成的 Bot 工作会话会保留在侧栏并标记为已完成，由你手动归档。",
            )),
            switch_btn(
                t,
                "sw-bot-archive",
                this.settings.bot_auto_archive,
                false,
                cx,
                |this, _, cx| {
                    this.settings.bot_auto_archive = !this.settings.bot_auto_archive;
                    cx.notify();
                },
            ),
        )))
}

pub(crate) fn render_devtools_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();
    let open_menu = this.settings.open_menu;

    if let Some(sub @ (SubPage::SshServers | SubPage::SshCredentials | SubPage::SshAudit)) =
        this.settings.subpage
    {
        let (title, subtitle, empty_icon, empty_title, empty_hint) = match sub {
            SubPage::SshServers => (
                t.tr("Servers", "服务器"),
                t.tr(
                    "Connect like `ssh` in your terminal, reusing your keys and SSH config.",
                    "照 `ssh` 的方式连接，沿用你的密钥和配置。",
                ),
                "ServerStack02Icon",
                t.tr("No servers yet", "还没有服务器"),
                t.tr(
                    "Import from your SSH config or add a server manually.",
                    "从 SSH 配置导入，或者手动添加一台。",
                ),
            ),
            SubPage::SshCredentials => (
                t.tr("Credentials", "凭据"),
                t.tr(
                    "Store passwords and keys for servers that cannot sign in from SSH config automatically.",
                    "给 SSH 配置无法自动登录的服务器存密码和密钥。",
                ),
                "SquareLock02Icon",
                t.tr("No credentials stored", "还没有凭据"),
                t.tr(
                    "Credentials are encrypted in your system keychain and never visible to agents.",
                    "凭据通过系统钥匙串加密保存，智能体无法读取。",
                ),
            ),
            _ => (
                t.tr("Audit log", "审计日志"),
                t.tr(
                    "Commands executed by agents across your managed SSH servers.",
                    "智能体在各台服务器上执行了什么。",
                ),
                "Notebook01Icon",
                t.tr("No audit records yet", "暂无审计记录"),
                t.tr(
                    "Every SSH command run by an agent will be logged here.",
                    "智能体在托管 SSH 服务器上执行的每条命令都会记入审计日志。",
                ),
            ),
        };
        return col()
            .child(subpage_header(
                t,
                "back-from-ssh-subpage",
                t.tr("Developer tools", "开发工具"),
                title,
                subtitle,
                cx,
                |this, _, cx| {
                    this.settings.subpage = None;
                    this.settings.scroll_epoch += 1;
                    cx.notify();
                },
            ))
            .child(empty_state_card(
                t,
                empty_icon,
                empty_title,
                empty_hint,
                None,
            ));
    }

    let shell_opts: &[(usize, &str, Option<&str>)] = if cfg!(target_os = "windows") {
        &[
            (0, "PowerShell 7 (pwsh.exe)", None),
            (1, "Windows PowerShell", None),
            (2, "Command Prompt (cmd.exe)", None),
            (3, "WSL (bash)", None),
        ]
    } else {
        &[
            (0, "zsh (/bin/zsh)", None),
            (1, "bash (/bin/bash)", None),
            (2, "fish", None),
        ]
    };
    let shell_name = shell_opts[this.settings.terminal_shell_idx.min(shell_opts.len() - 1)].1;
    let term_fonts: &[(usize, &str, Option<&str>)] = &[
        (0, t.tr("Code font", "代码字体"), None),
        (1, "JetBrains Mono", None),
        (2, "Consolas", None),
        (3, "Cascadia Code", None),
    ];
    let term_font_label = term_fonts[this.settings.terminal_font_idx.min(term_fonts.len() - 1)].1;
    let term_pt = this.settings.terminal_font_size;

    let workspace_seg = segmented(
        t,
        "seg-new-session-workspace",
        this.settings.new_session_workspace,
        &[
            (0usize, t.tr("Local folder", "本地文件夹")),
            (1, t.tr("New worktree", "新工作树")),
            (2, t.tr("Remember", "记住上次选择")),
        ],
        cx,
        |this, val, _, cx| {
            this.settings.new_session_workspace = val;
            cx.notify();
        },
    );

    let autofix_seg = segmented(
        t,
        "seg-autofix-max",
        this.settings.autofix_max_failures,
        &[(1u8, "1"), (3, "3"), (5, "5"), (10, "10")],
        cx,
        |this, val, _, cx| {
            this.settings.autofix_max_failures = val;
            cx.notify();
        },
    );

    let term_size_seg = segmented(
        t,
        "seg-term-size",
        term_pt,
        &[(12u8, "12 px"), (13, "13 px"), (14, "14 px")],
        cx,
        |this, sz, _, cx| {
            this.settings.terminal_font_size = sz;
            cx.notify();
        },
    );

    let term_preview = col()
        .p(px(12.))
        .gap(px(4.))
        .rounded(px(9.))
        .bg(t.c("settings-term-bg"))
        .border_1()
        .border_color(t.c("border-default"))
        .font_family("JetBrains Mono")
        .text_size(px(f32::from(term_pt)))
        .line_height(px(f32::from(term_pt) + 6.))
        .child(
            row()
                .flex_wrap()
                .gap(px(6.))
                .child(
                    div()
                        .text_color(t.c("settings-term-path"))
                        .child("~/code/Kettu"),
                )
                .child(
                    div()
                        .text_color(t.c("settings-term-branch"))
                        .child("git:(rust)"),
                )
                .child(div().text_color(t.c("settings-term-ok")).child("❯"))
                .child(
                    div()
                        .text_color(t.c("settings-term-ink"))
                        .child("cargo check -p kettu-desktop"),
                ),
        )
        .child(
            div()
                .text_color(t.c("settings-term-faint"))
                .child("    Finished `dev` profile [unoptimized] target(s) in 0.84s"),
        );

    let can_open_pane = !this.sessions[this.active].project.is_empty();
    let open_git_btn = can_open_pane.then(|| {
        ghost_btn(
            t,
            "btn-open-git-pane",
            t.tr("Open panel", "打开面板"),
            cx,
            |this, window, cx| {
                this.close_settings(window, cx);
                this.navigate(Page::Chat, window, cx);
                this.show_pane(Some(Pane::Git), cx);
            },
        )
        .into_any_element()
    });
    let open_term_btn = can_open_pane.then(|| {
        ghost_btn(
            t,
            "btn-open-term-pane",
            t.tr("Open panel", "打开面板"),
            cx,
            |this, window, cx| {
                this.close_settings(window, cx);
                this.navigate(Page::Chat, window, cx);
                this.show_pane(Some(Pane::Terminal), cx);
            },
        )
        .into_any_element()
    });

    col()
        .child(page_header(
            t,
            t.tr("Developer tools", "开发工具"),
            t.tr(
                "Git, worktrees, terminal, and SSH servers used by agents.",
                "智能体用到的 Git、工作树、终端和 SSH 服务器。",
            ),
        ))
        .child(first_group_head(
            t,
            "Git",
            None,
            open_git_btn,
            Some(t.tr(
                "Branches, changes, PRs, and checks in the header rely on these tools.",
                "顶栏中的分支与更改、PR 和它的检查结果，都靠下面两个工具。",
            )),
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "devtools-git-cli",
                    flashed,
                    true,
                    "Git",
                    Some(t.tr(
                        "Branches, changes, and commits in the header.",
                        "顶栏中的分支、更改和提交。",
                    )),
                    status_pill(t, PillTone::Success, t.tr("Found", "已找到")),
                ))
                .child(setting_row(
                    t,
                    "devtools-gh-cli",
                    flashed,
                    false,
                    "GitHub CLI",
                    Some(t.tr(
                        "Inspect pull requests and CI checks through `gh`.",
                        "通过 gh 查看 PR 及其检查结果。",
                    )),
                    status_pill(t, PillTone::Neutral, t.tr("Not checked", "未检查")),
                ))
                .child(setting_row(
                    t,
                    "devtools-git",
                    flashed,
                    false,
                    t.tr("Fetch in the background", "在后台抓取"),
                    Some(t.tr(
                        "Every 5 minutes, keeping ahead and behind commit counts up to date.",
                        "每 5 分钟一次，让领先和落后的提交数保持最新。",
                    )),
                    switch_btn(
                        t,
                        "sw-git-fetch",
                        this.settings.git_background_fetch,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.git_background_fetch =
                                !this.settings.git_background_fetch;
                            cx.notify();
                        },
                    ),
                )),
        )
        .child(group_head(
            t,
            t.tr("Worktrees", "工作树"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "devtools-new-workspace",
                    flashed,
                    true,
                    t.tr(
                        "Default workspace for new project sessions",
                        "新建项目会话默认工作区",
                    ),
                    Some(t.tr(
                        "Default behavior in Git repositories; can be overridden per project.",
                        "在 Git 仓库中新建项目会话时的默认工作方式，单个项目可单独覆盖。",
                    )),
                    workspace_seg,
                ))
                .child(setting_row(
                    t,
                    "devtools-worktree-root",
                    flashed,
                    false,
                    t.tr("Worktree location", "工作树存放位置"),
                    Some(t.tr(
                        "Where new session worktrees are created on this computer.",
                        "这台电脑上会话的新工作树放在哪里。",
                    )),
                    row()
                        .gap(px(8.))
                        .child(status_pill(
                            t,
                            PillTone::Neutral,
                            t.tr("Next to each project", "放在每个项目旁边"),
                        ))
                        .child(secondary_btn(
                            t,
                            "btn-worktree-choose",
                            t.tr("Choose…", "选择…"),
                            None,
                            cx,
                            |this, _, cx| {
                                let msg = this.theme.tr(
                                    "Worktree folder picker UI placeholder.",
                                    "工作树存放位置选择 UI 占位。",
                                );
                                this.notice(msg, cx);
                            },
                        )),
                ))
                .child(setting_row(
                    t,
                    "devtools-autofix-max",
                    flashed,
                    false,
                    t.tr("Default AutoFix failure limit", "默认 AutoFix 熔断次数"),
                    Some(t.tr(
                        "Pause AutoFix automatically after this many consecutive failures (1–20).",
                        "连续修复失败达到此次数后自动熔断挂起当前 PR，等待手动重试（1–20 次）。",
                    )),
                    autofix_seg,
                )),
        )
        .child(group_head(
            t,
            t.tr("Terminal", "终端"),
            None,
            open_term_btn,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "devtools-term-shell",
                    flashed,
                    true,
                    "Shell",
                    Some(if cfg!(target_os = "windows") {
                        t.tr(
                            "Uses pwsh if installed, otherwise Windows PowerShell, or pick another program.",
                            "已安装 pwsh 时使用 pwsh，否则使用 Windows PowerShell；也可以选择其他程序。",
                        )
                    } else {
                        t.tr(
                            "Your login shell or a program you choose.",
                            "你的登录 shell，或你选择的程序。",
                        )
                    }),
                    select_trigger(t, "menu-term-shell", open_menu, None, shell_name, cx),
                ))
                .when(open_menu == Some("menu-term-shell"), |el| {
                    el.child(inline_select_menu(
                        t,
                        "menu-term-shell-opt",
                        this.settings.terminal_shell_idx,
                        shell_opts,
                        cx,
                        |this, idx, _, _| {
                            this.settings.terminal_shell_idx = idx;
                        },
                    ))
                })
                .child(setting_row(
                    t,
                    "devtools-term-font",
                    flashed,
                    false,
                    t.tr("Font", "字体"),
                    Some(t.tr(
                        "Installed monospace font (e.g. a Nerd Font); missing glyphs fall back to the code font.",
                        "这台电脑上已安装的字体，例如能显示提示符图标的 Nerd Font。缺少的字形由代码字体补上。",
                    )),
                    select_trigger(t, "menu-term-font", open_menu, None, term_font_label, cx),
                ))
                .when(open_menu == Some("menu-term-font"), |el| {
                    el.child(inline_select_menu(
                        t,
                        "menu-term-font-opt",
                        this.settings.terminal_font_idx,
                        term_fonts,
                        cx,
                        |this, idx, _, _| {
                            this.settings.terminal_font_idx = idx;
                        },
                    ))
                })
                .child(setting_block_row(
                    t,
                    ("devtools-terminal", flashed, false),
                    (
                        t.tr("Font size", "字号"),
                        Some(t.tr("In pixels.", "单位：像素。")),
                    ),
                    Some(term_size_seg.into_any_element()),
                    term_preview,
                ))
                .when(!cfg!(target_os = "macos"), |el| {
                    el.child(setting_row(
                        t,
                        "devtools-term-copy",
                        flashed,
                        false,
                        t.tr(
                            "Copy and paste with Ctrl+C / Ctrl+V",
                            "使用 Ctrl+C / Ctrl+V 复制和粘贴",
                        ),
                        Some(t.tr(
                            "Ctrl+C copies when text is selected (otherwise sends interrupt); Ctrl+V pastes.",
                            "选中文本时按 Ctrl+C 复制（未选中时仍发送中断信号），按 Ctrl+V 粘贴。",
                        )),
                        switch_btn(
                            t,
                            "sw-term-ctrlcv",
                            this.settings.terminal_ctrl_c_copy,
                            false,
                            cx,
                            |this, _, cx| {
                                this.settings.terminal_ctrl_c_copy =
                                    !this.settings.terminal_ctrl_c_copy;
                                cx.notify();
                            },
                        ),
                    ))
                }),
        )
        .child(group_head(
            t,
            t.tr("SSH servers", "SSH 服务器"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "devtools-ssh-enabled",
                    flashed,
                    true,
                    t.tr("Let agents use SSH servers", "让智能体使用 SSH 服务器"),
                    Some(t.tr(
                        "Agents ask before connecting, and every command is recorded in the audit log.",
                        "智能体连接前会先征得你同意，每条命令都会记入审计日志。",
                    )),
                    switch_btn(
                        t,
                        "sw-ssh-enabled",
                        this.settings.ssh_enabled,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.ssh_enabled = !this.settings.ssh_enabled;
                            cx.notify();
                        },
                    ),
                ))
                .child(nav_row(
                    t,
                    ("devtools-ssh-servers", false),
                    Some(icon("ServerStack02Icon", 16., t.c("shell-muted")).into_any_element()),
                    (
                        t.tr("Servers", "服务器"),
                        Some(t.tr(
                            "Connect like ssh, reusing your keys and config.",
                            "照 ssh 的方式连接，沿用你的密钥和配置。",
                        )),
                    ),
                    Some(t.tr("0 servers", "0 台服务器")),
                    cx,
                    |this, _, cx| {
                        this.settings.subpage = Some(SubPage::SshServers);
                        this.settings.scroll_epoch += 1;
                        cx.notify();
                    },
                ))
                .child(nav_row(
                    t,
                    ("devtools-ssh-credentials", false),
                    Some(icon("SquareLock02Icon", 16., t.c("shell-muted")).into_any_element()),
                    (
                        t.tr("Credentials", "凭据"),
                        Some(t.tr(
                            "Passwords and keys for servers SSH config cannot sign in to automatically.",
                            "给 SSH 配置无法自动登录的服务器存密码和密钥。",
                        )),
                    ),
                    Some("0"),
                    cx,
                    |this, _, cx| {
                        this.settings.subpage = Some(SubPage::SshCredentials);
                        this.settings.scroll_epoch += 1;
                        cx.notify();
                    },
                ))
                .child(nav_row(
                    t,
                    ("devtools-ssh-audit", false),
                    Some(icon("Notebook01Icon", 16., t.c("shell-muted")).into_any_element()),
                    (
                        t.tr("Audit log", "审计日志"),
                        Some(t.tr(
                            "What agents ran on each server.",
                            "智能体在各台服务器上执行了什么。",
                        )),
                    ),
                    Some(t.tr("0 today", "今日 0 条")),
                    cx,
                    |this, _, cx| {
                        this.settings.subpage = Some(SubPage::SshAudit);
                        this.settings.scroll_epoch += 1;
                        cx.notify();
                    },
                )),
        )
}

pub(crate) fn render_permissions_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();
    let stop_shortcut = if cfg!(target_os = "macos") {
        "⌃⌥⌘."
    } else {
        "Ctrl+Alt+Shift+."
    };

    col()
        .child(page_header(
            t,
            t.tr("Permissions", "权限"),
            t.tr(
                "What Kettu and agents can do on this computer, and what they can use without asking first.",
                "Kettu 和智能体在这台电脑上能做什么，以及哪些不用先问就能用。",
            ),
        ))
        .child(card(t, true).child(setting_row(
            t,
            "permissions-guardrails",
            flashed,
            true,
            t.tr("Strict permissions", "收紧权限"),
            Some(t.tr(
                "When on, agents and Bots confirm before creating Bots, accessing new projects, opening new websites, changing settings, or using tabs, terminals, and routines.",
                "开启后，智能体或 Bot 创建或修改 Bot、访问未授权项目、打开新网址、修改设置，或使用标签页、终端与定时任务前，都会先弹出确认卡片。",
            )),
            switch_btn(
                t,
                "sw-perm-strict",
                this.settings.strict_command_guard,
                false,
                cx,
                |this, _, cx| {
                    this.settings.strict_command_guard = !this.settings.strict_command_guard;
                    cx.notify();
                },
            ),
        )))
        .when(cfg!(target_os = "macos"), |el| {
            el.child(group_head(
                t,
                t.tr("System permissions", "系统权限"),
                None,
                None,
                None,
            ))
            .child(
                card(t, false)
                    .child(setting_row(
                        t,
                        "perm-sys-fda",
                        flashed,
                        true,
                        t.tr("Full Disk Access", "完全磁盘访问权限"),
                        Some(t.tr(
                            "Allow reading protected folders when agents need them.",
                            "智能体需要时，可读取其他应用数据与受保护文件夹。",
                        )),
                        status_pill(t, PillTone::Neutral, t.tr("Not checked", "未检查")),
                    ))
                    .child(setting_row(
                        t,
                        "perm-sys-ax",
                        flashed,
                        false,
                        t.tr("Accessibility", "辅助功能"),
                        Some(t.tr(
                            "Computer use: click and type inside apps.",
                            "Computer use：在应用中点击与输入。",
                        )),
                        status_pill(t, PillTone::Neutral, t.tr("Not checked", "未检查")),
                    ))
                    .child(setting_row(
                        t,
                        "perm-sys-screen",
                        flashed,
                        false,
                        t.tr("Screen Recording", "屏幕录制"),
                        Some(t.tr(
                            "Computer use: view application window contents.",
                            "Computer use：查看应用窗口内容。",
                        )),
                        status_pill(t, PillTone::Neutral, t.tr("Not checked", "未检查")),
                    )),
            )
        })
        .child(group_head(t, "Computer use", None, None, None))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "permissions-computer-use",
                    flashed,
                    true,
                    t.tr(
                        "Allow agents to use this computer",
                        "允许智能体使用这台电脑",
                    ),
                    Some(t.tr(
                        "Agents can inspect app windows, click, and type in the background. Each app asks the first time per session.",
                        "智能体可以读取应用的窗口，并在后台点击和输入。每个应用在一个会话里第一次使用前都会先问你。",
                    )),
                    switch_btn(
                        t,
                        "sw-cua-enabled",
                        this.settings.computer_use_enabled,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.computer_use_enabled =
                                !this.settings.computer_use_enabled;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "perm-cua-remote",
                    flashed,
                    false,
                    t.tr(
                        "Allow paired computers' agents to automate this computer",
                        "允许已配对电脑的 Agent 自动化操作这台电脑",
                    ),
                    Some(t.tr(
                        "Off by default and editable only on this computer.",
                        "默认关闭，且仅可在这台电脑本机更改。",
                    )),
                    switch_btn(
                        t,
                        "sw-cua-remote",
                        this.settings.computer_use_remote_agent,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.computer_use_remote_agent =
                                !this.settings.computer_use_remote_agent;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "perm-cua-pause",
                    flashed,
                    false,
                    t.tr(
                        "Pause when you use the same app",
                        "你用同一个应用时暂停",
                    ),
                    Some(t.tr(
                        "Wait whenever you click or type inside the app an agent is operating.",
                        "你在智能体正在用的应用里点击或按键时就算接管，智能体会等着；交还后它接着做。",
                    )),
                    switch_btn(
                        t,
                        "sw-cua-pause",
                        this.settings.computer_use_pause_on_use,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.computer_use_pause_on_use =
                                !this.settings.computer_use_pause_on_use;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "perm-cua-stop",
                    flashed,
                    false,
                    t.tr("Stop from anywhere", "在任何地方停止"),
                    Some(t.tr(
                        "Stop Computer use immediately from any application.",
                        "在任何应用里停止使用电脑，Kettu 在后台时也行。",
                    )),
                    status_pill(t, PillTone::Neutral, stop_shortcut),
                ))
                .when(cfg!(target_os = "windows"), |el| {
                    el.child(setting_row(
                        t,
                        "perm-cua-windows",
                        flashed,
                        false,
                        "Windows",
                        Some(t.tr(
                            "No extra permissions required. Elevated administrator windows cannot be automated.",
                            "不需要额外授权。以管理员身份运行的应用窗口无法使用。",
                        )),
                        status_pill(t, PillTone::Success, t.tr("No permission needed", "无需授权")),
                    ))
                })
                .child(setting_row(
                    t,
                    "perm-cua-apps",
                    flashed,
                    false,
                    t.tr("Always allowed apps", "始终允许的应用"),
                    Some(t.tr(
                        "Apps you mark as Always allow on a session card appear here.",
                        "你在会话卡片上选了“始终允许”的应用会显示在这里。",
                    )),
                    status_pill(t, PillTone::Neutral, t.tr("None yet", "还没有应用")),
                )),
        )
        .child(group_head(
            t,
            t.tr("Agents", "智能体"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(setting_row(
            t,
            "perm-agent-passwords",
            flashed,
            true,
            t.tr("Allow agents to enter passwords", "允许智能体输入密码"),
            Some(t.tr(
                "Agents may type passwords or verification codes you provide (e.g. test accounts). Typed values pass through their model API.",
                "智能体可以输入你给它的或项目里写着的密码和验证码，比如测试账号的。它输入的内容会经过它的模型 API。",
            )),
            switch_btn(
                t,
                "sw-agent-passwords",
                this.settings.agent_passwords,
                false,
                cx,
                |this, _, cx| {
                    this.settings.agent_passwords = !this.settings.agent_passwords;
                    cx.notify();
                },
            ),
        )))
        .child(group_head(
            t,
            t.tr("Project folders", "项目目录"),
            Some(0),
            None,
            None,
        ))
        .child(empty_state_card(
            t,
            "Shield01Icon",
            t.tr("No project config permissions yet", "还没有项目配置授权记录"),
            t.tr(
                "Folders whose project settings, skills, hooks, or MCP servers you allowed or skipped appear here.",
                "当项目目录声明了自定义配置、技能、Hook 或 MCP 服务器，且你在会话卡片中点了允许或跳过后，会列在这里。",
            ),
            None,
        ))
        .child(group_head(
            t,
            t.tr("Always allowed sites", "始终允许的站点"),
            Some(0),
            None,
            None,
        ))
        .child(empty_state_card(
            t,
            "Globe02Icon",
            t.tr("No always-allowed sites yet", "尚未有始终允许的站点"),
            t.tr(
                "Sites you allow agents to open without asking in a project appear here.",
                "在站点卡片上选择“此项目始终允许”时，站点会添加到这里。",
            ),
            None,
        ))
        .child(group_head(
            t,
            t.tr("Always allowed simulators & devices", "始终允许的模拟器与真机"),
            Some(0),
            None,
            None,
        ))
        .child(empty_state_card(
            t,
            "SmartPhone01Icon",
            t.tr("No always-allowed devices yet", "还没有始终允许的设备"),
            t.tr(
                "Choose “Always allow this device” when an agent asks to use a simulator or phone.",
                "智能体询问时选“始终允许这台设备”即可。",
            ),
            None,
        ))
        .child(group_head(
            t,
            t.tr("Artifact page permissions", "产物页面权限"),
            Some(0),
            None,
            None,
        ))
        .child(empty_state_card(
            t,
            "StackStarIcon",
            t.tr("No page permissions", "没有页面权限"),
            t.tr(
                "Artifacts you allow to read project files or ask your agent appear here.",
                "页面请求读取项目文件或向你的智能体提问、你允许后，会列在这里。",
            ),
            None,
        ))
}

pub(crate) fn render_artifacts_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();

    col()
        .child(page_header(
            t,
            t.tr("Artifacts", "产物"),
            t.tr(
                "Documents agents write into projects, and pages published as links.",
                "智能体写进项目的文档，以及发布成链接的页面。",
            ),
        ))
        .child(first_group_head(
            t,
            t.tr("Built-in capabilities", "内置能力"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(setting_row(
            t,
            "artifacts-mcp",
            flashed,
            true,
            t.tr("Enable artifacts in agents", "在智能体中启用产物"),
            Some(t.tr(
                "Manage artifact MCP tools and the built-in kettu-artifacts skill for new sessions.",
                "统一管理产物 MCP 工具。关闭「产物」能力组会同步停用内置 kettu-artifacts 技能与引导词，对新建会话生效。",
            )),
            switch_btn(
                t,
                "sw-art-mcp",
                this.settings.artifacts_builtin_mcp,
                false,
                cx,
                |this, _, cx| {
                    this.settings.artifacts_builtin_mcp = !this.settings.artifacts_builtin_mcp;
                    cx.notify();
                },
            ),
        )))
        .child(group_head(
            t,
            t.tr("Documents", "文档"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(setting_row(
            t,
            "artifacts-save-project",
            flashed,
            true,
            t.tr("Save documents as project files", "把文档写成项目里的文件"),
            Some(t.tr(
                "Also save agent-written documents as Markdown in the project's docs folder and update them on each revision.",
                "智能体在项目会话里写的文档，同时以 Markdown 存进项目的 docs 文件夹，之后每个新版本都写回这个文件。",
            )),
            switch_btn(
                t,
                "sw-art-mirror",
                this.settings.artifacts_mirror_workspace,
                false,
                cx,
                |this, _, cx| {
                    this.settings.artifacts_mirror_workspace =
                        !this.settings.artifacts_mirror_workspace;
                    cx.notify();
                },
            ),
        )))
        .child(group_head(t, "Kettu", None, None, None))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "artifacts-kettu-account",
                    flashed,
                    true,
                    t.tr("Kettu account", "Kettu 账号"),
                    Some(t.tr(
                        "Publish artifacts to Kettu using the Kettu account signed in on this computer.",
                        "用这台电脑登录的 Kettu 账号把产物发布到 Kettu。",
                    )),
                    if this.live_account_signed_in() {
                        status_pill(t, PillTone::Success, t.tr("Signed in", "已登录"))
                            .into_any_element()
                    } else {
                        secondary_btn(
                            t,
                            "btn-art-goto-account",
                            t.tr("Account", "前往登录"),
                            None,
                            cx,
                            |this, _, cx| {
                                this.settings.open_section(SectionId::Account);
                                cx.notify();
                            },
                        )
                        .into_any_element()
                    },
                ))
                .child(setting_row(
                    t,
                    "artifacts-auto-publish",
                    flashed,
                    false,
                    t.tr("Publish privately by default", "默认私有发布"),
                    Some(t.tr(
                        "Automatically publish new artifacts privately to Kettu and keep them synced with the latest version.",
                        "打开后，新建的产物会以私有方式发布到 Kettu，并跟着最新版本自动更新。",
                    )),
                    switch_btn(
                        t,
                        "sw-art-auto-pub",
                        this.settings.artifacts_auto_publish,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.artifacts_auto_publish =
                                !this.settings.artifacts_auto_publish;
                            cx.notify();
                        },
                    ),
                )),
        )
        .child(group_head(
            t,
            t.tr("Published", "已发布"),
            Some(0),
            None,
            None,
        ))
        .child(empty_state_card(
            t,
            "Share08Icon",
            t.tr("No artifacts published yet", "还没有发布任何产物"),
            t.tr(
                "Published Kettu or Cloudflare Pages artifact links appear here.",
                "发布到 Kettu 或 Cloudflare 账号的产物链接会列在这里。",
            ),
            None,
        ))
        .child(group_head(
            t,
            t.tr("Your own Cloudflare account", "自己的 Cloudflare 账号"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(setting_row(
            t,
            "artifacts-cloudflare",
            flashed,
            true,
            t.tr("Cloudflare account", "Cloudflare 账号"),
            Some(t.tr(
                "Publish artifacts through your own Cloudflare account using a Workers Scripts Edit API token.",
                "通过你自己的 Cloudflare 账号发布产物。粘贴 API token 后即可连接。",
            )),
            secondary_btn(
                t,
                "btn-art-cf-connect",
                t.tr("Connect", "连接"),
                None,
                cx,
                |this, _, cx| {
                    let msg = this.theme.tr(
                        "Cloudflare publishing UI placeholder.",
                        "Cloudflare 账号连接 UI 占位。",
                    );
                    this.notice(msg, cx);
                },
            ),
        )))
}

pub(crate) fn render_usage_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();
    let open_menu = this.settings.open_menu;
    let scan_on = this.settings.usage_local_scan;
    let unit = this.settings.usage_token_unit;
    let cleared = this.settings.usage_record_cleared;

    let mut agent_stats: [(&'static str, &'static str, usize, u64); 3] = [
        ("ClaudeMark", "Claude Code", 0, 0),
        ("CodexMark", "Codex", 0, 0),
        ("OpenCodeMark", "OpenCode", 0, 0),
    ];

    for session in &this.sessions {
        if session.messages.is_empty() {
            continue;
        }
        let slot = match session.agent {
            "CodexMark" => 1,
            "OpenCodeMark" => 2,
            _ => 0,
        };
        agent_stats[slot].2 += 1;
        let chars: usize = session
            .messages
            .iter()
            .map(|m| match m {
                Message::User(s) | Message::Assistant(s) => s.len(),
                Message::Tool { title, body, .. } => title.len() + body.len(),
                Message::Permission { title, detail, .. } => title.len() + detail.len(),
                Message::Deck => 240,
            })
            .sum();
        agent_stats[slot].3 += ((chars as u64).div_ceil(3)).max(1);
    }

    let fmt_tok = |raw: u64| -> String {
        if cleared || raw == 0 {
            return "0".to_owned();
        }
        match unit {
            TokenUnit::Compact | TokenUnit::Kmb => {
                if raw >= 1_000_000 {
                    format!("{:.2}M", raw as f64 / 1_000_000.0)
                } else if raw >= 1_000 {
                    format!("{:.1}K", raw as f64 / 1_000.0)
                } else {
                    raw.to_string()
                }
            }
            TokenUnit::Exact => format_thousands(raw),
        }
    };

    let sidebar_opts: &[(usize, &str, Option<&str>)] = &[
        (
            0,
            t.tr("Plan limit & today's spend", "套餐限额波纹与今日花费"),
            None,
        ),
        (1, t.tr("Today's tokens", "仅显示今日 Token 数"), None),
        (
            2,
            t.tr("5h / weekly plan window only", "仅显示套餐限额进度"),
            None,
        ),
        (3, t.tr("Hidden", "在侧边栏隐藏"), None),
    ];
    let sidebar_choice = sidebar_opts[this.settings.usage_sidebar_mode].1;

    let unit_seg = segmented(
        t,
        "seg-token-unit",
        unit,
        &[
            (TokenUnit::Compact, t.tr("Compact (K / M)", "紧凑 (K / M)")),
            (TokenUnit::Exact, t.tr("Exact", "精确数字")),
        ],
        cx,
        |this, u, _, cx| {
            this.settings.usage_token_unit = u;
            cx.notify();
        },
    );

    let total_tokens: u64 = if cleared {
        0
    } else {
        agent_stats.iter().map(|s| s.3).sum()
    };
    let total_tok_str = fmt_tok(total_tokens);

    let indicator_labels = [
        (t.tr("Context ring", "上下文环"), total_tok_str.as_str()),
        (t.tr("5h plan window", "5h 套餐窗口"), "—"),
        (t.tr("Weekly limit", "周限额"), "—"),
        (t.tr("Turn cost", "单轮费用"), "—"),
        (t.tr("Cache hit rate", "缓存命中率"), "—"),
    ];

    let mut indicator_pills = row().flex_wrap().gap(px(6.));
    let mut active_gauges = row()
        .mt(px(8.))
        .px(px(12.))
        .h(px(30.))
        .gap(px(12.))
        .rounded(px(8.))
        .bg(t.c("bg-app"))
        .border_1()
        .border_color(t.c("border-subtle"));
    let mut any_gauge = false;

    for (idx, (label, sample)) in indicator_labels.into_iter().enumerate() {
        let on = this.settings.usage_composer_pills[idx];
        if on {
            any_gauge = true;
            active_gauges = active_gauges.child(
                row()
                    .gap(px(4.))
                    .child(div().w(px(6.)).h(px(6.)).rounded(px(99.)).bg(if idx == 0 {
                        t.c("composer-meter-ok")
                    } else {
                        t.c("composer-meter-mid")
                    }))
                    .child(
                        div()
                            .text_size(px(t.ui - 1.5))
                            .text_color(t.c("shell-muted"))
                            .child(format!("{label}: {sample}")),
                    ),
            );
        }
        indicator_pills = indicator_pills.child(
            row()
                .id(("usage-ind-pill", idx))
                .cursor_pointer()
                .h(px(28.))
                .px(px(10.))
                .gap(px(5.))
                .rounded(px(7.))
                .bg(if on {
                    t.c("control-on-tint")
                } else {
                    t.c("bg-app")
                })
                .border_1()
                .border_color(if on {
                    t.c("control-on")
                } else {
                    t.c("border-default")
                })
                .text_size(px(t.ui - 1.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if on {
                    t.c("control-on")
                } else {
                    t.c("shell-muted")
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.usage_composer_pills[idx] =
                        !this.settings.usage_composer_pills[idx];
                    cx.notify();
                }))
                .when(on, |el| {
                    el.child(icon("Tick02Icon", 12., t.c("control-on")))
                })
                .child(label),
        );
    }

    if !any_gauge {
        active_gauges = active_gauges.child(
            div()
                .text_size(px(t.ui - 1.5))
                .text_color(t.c("shell-faint"))
                .child(t.tr(
                    "Composer footer meters hidden.",
                    "输入框底部用量指标已全部隐藏。",
                )),
        );
    }

    let clear_ctl = if this.settings.confirm_clear_usage {
        row()
            .gap(px(6.))
            .child(ghost_btn(
                t,
                "btn-cancel-clear-usage",
                t.tr("Cancel", "取消"),
                cx,
                |this, _, cx| {
                    this.settings.confirm_clear_usage = false;
                    cx.notify();
                },
            ))
            .child(danger_btn(
                t,
                "btn-confirm-clear-usage",
                t.tr("Clear record", "确认清空"),
                true,
                cx,
                |this, _, cx| {
                    this.settings.confirm_clear_usage = false;
                    this.settings.usage_record_cleared = true;
                    let msg = this.theme.tr(
                        "Cleared Kettu's in-memory usage tally.",
                        "已清空 Kettu 内存中的用量统计汇总。",
                    );
                    this.notice(msg, cx);
                    cx.notify();
                },
            ))
            .into_any_element()
    } else {
        danger_btn(
            t,
            "btn-ask-clear-usage",
            t.tr("Clear record…", "清空记录…"),
            false,
            cx,
            |this, _, cx| {
                this.settings.confirm_clear_usage = true;
                cx.notify();
            },
        )
        .into_any_element()
    };

    let mut local_card = card(t, false).child(setting_row(
        t,
        "usage-local-scan",
        flashed,
        true,
        t.tr("Usage on this computer", "统计本机智能体会话用量"),
        Some(t.tr(
            "Count tokens from active in-memory sessions without scanning user disk logs.",
            "基于当前内存工作台中的真实会话消息计算 Token，不扫描宿主磁盘日志。",
        )),
        switch_btn(t, "sw-usage-scan", scan_on, false, cx, |this, _, cx| {
            this.settings.usage_local_scan = !this.settings.usage_local_scan;
            cx.notify();
        }),
    ));

    if scan_on {
        for (mark, name, sess_count, toks) in agent_stats {
            let shown_sessions = if cleared { 0 } else { sess_count };
            let tok_str = fmt_tok(toks);
            let sub = if t.zh {
                format!("{shown_sessions} 个内存会话")
            } else {
                format!("{shown_sessions} in-memory sessions")
            };
            local_card = local_card.child(
                row()
                    .min_h(px(48.))
                    .py(px(8.))
                    .pl(px(16.))
                    .pr(px(14.))
                    .gap(px(12.))
                    .justify_between()
                    .border_t_1()
                    .border_color(t.c("border-subtle"))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(10.))
                            .child(icon(mark, 16., t.c("shell-ink")))
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(t.ui - 0.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.c("shell-ink"))
                                            .child(name),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(t.ui - 1.5))
                                            .text_color(t.c("shell-faint"))
                                            .child(sub),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .font_family("JetBrains Mono")
                            .text_size(px(t.ui - 1.))
                            .text_color(t.c("shell-muted"))
                            .child(format!("{tok_str} tok")),
                    ),
            );
        }

        local_card = local_card.child(
            row()
                .px(px(16.))
                .py(px(10.))
                .justify_between()
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .bg(t.c("bg-subtle"))
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .text_color(t.c("shell-muted"))
                        .child(if cleared {
                            t.tr(
                                "Tally cleared — click Recalculate to count current sessions.",
                                "统计已清空 — 点击「重新统计」可按当前会话重新汇总。",
                            )
                        } else {
                            t.tr(
                                "Derived live from current workbench sessions; disk logs untouched.",
                                "实时汇总自当前工作台会话数据，不读取磁盘历史日志。",
                            )
                        }),
                )
                .child(secondary_btn(
                    t,
                    "btn-usage-sync-now",
                    t.tr("Recalculate", "重新统计"),
                    Some("RefreshIcon"),
                    cx,
                    |this, _, cx| {
                        this.settings.usage_record_cleared = false;
                        this.settings.usage_sync_count += 1;
                        let msg = this.theme.tr(
                            "Recalculated token usage from active sessions.",
                            "已根据当前内存会话重新统计 Token 用量。",
                        );
                        this.notice(msg, cx);
                        cx.notify();
                    },
                )),
        );
    }

    col()
        .child(page_header(
            t,
            t.tr("Usage", "用量"),
            t.tr(
                "Local session token accounting, sidebar & composer meters, and token formatting.",
                "当前工作台会话 Token 统计、侧栏与输入框用量仪表及单位格式。",
            ),
        ))
        .child(first_group_head(
            t,
            t.tr("Local accounting", "本机用量汇总"),
            None,
            Some(
                ghost_btn(
                    t,
                    "btn-jump-usage-page",
                    t.tr("Open Usage page", "打开用量页"),
                    cx,
                    |this, window, cx| {
                        this.close_settings(window, cx);
                        this.navigate(Page::Usage, window, cx);
                    },
                )
                .into_any_element(),
            ),
            None,
        ))
        .child(local_card)
        .child(group_head(
            t,
            t.tr("Sidebar & composer meters", "侧边栏与输入框仪表"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "usage-sidebar-composer",
                    flashed,
                    true,
                    t.tr("Show in the sidebar footer", "侧边栏底部显示内容"),
                    Some(t.tr(
                        "Compact plan-limit wave and daily spend indicator.",
                        "在侧边栏底部展示的套餐限额液面槽与当日花费摘要。",
                    )),
                    select_trigger(t, "menu-usage-sidebar", open_menu, None, sidebar_choice, cx),
                ))
                .when(open_menu == Some("menu-usage-sidebar"), |el| {
                    el.child(inline_select_menu(
                        t,
                        "menu-usage-sidebar-opt",
                        this.settings.usage_sidebar_mode,
                        sidebar_opts,
                        cx,
                        |this, idx, _, _| {
                            this.settings.usage_sidebar_mode = idx;
                        },
                    ))
                })
                .child(setting_block_row(
                    t,
                    ("usage-composer-pills", flashed, false),
                    (
                        t.tr("Composer usage indicators", "输入框底部用量指标"),
                        Some(t.tr(
                            "Select which live gauges appear beside the model & effort controls.",
                            "勾选在提示词输入框底部状态条实时展示的指标。",
                        )),
                    ),
                    None,
                    col().child(indicator_pills).child(active_gauges),
                ))
                .child(setting_row(
                    t,
                    "usage-token-unit",
                    flashed,
                    false,
                    t.tr("Token number formatting", "Token 数量单位格式"),
                    Some(t.tr(
                        "Abbreviate large token counts or display full comma-grouped integers.",
                        "使用 K / M 紧凑缩写，或显示带千分位分隔符的完整整数。",
                    )),
                    unit_seg,
                )),
        )
        .child(group_head(
            t,
            t.tr("Data management", "数据管理"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(setting_row(
            t,
            "usage-clear",
            flashed,
            true,
            t.tr("Clear Kettu's usage record", "清空 Kettu 用量记录"),
            Some(t.tr(
                "Resets Kettu's cached tallies without modifying any sessions.",
                "仅重置 Kettu 内部缓存的统计数字，不会删除任何会话数据。",
            )),
            clear_ctl,
        )))
}

fn format_thousands(mut n: u64) -> String {
    if n == 0 {
        return "0".to_owned();
    }
    let mut groups = Vec::new();
    while n > 0 {
        groups.push((n % 1000) as u16);
        n /= 1000;
    }
    let mut out = String::new();
    for (i, g) in groups.iter().rev().enumerate() {
        if i == 0 {
            out.push_str(&g.to_string());
        } else {
            out.push_str(&format!(",{g:03}"));
        }
    }
    out
}

pub(crate) fn render_storage_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();

    let archived_rows: Vec<(usize, &'static str, String, String, usize)> = this
        .sessions
        .iter()
        .enumerate()
        .filter(|(_, s)| s.archived)
        .map(|(idx, s)| {
            let project = if s.project.is_empty() {
                t.tr("No project", "未绑定项目").to_owned()
            } else {
                s.project.clone()
            };
            (idx, s.agent, s.title.clone(), project, s.messages.len())
        })
        .collect();

    if this.settings.subpage == Some(SubPage::ArchivedSessions) {
        let list_view = if archived_rows.is_empty() {
            empty_state_card(
                t,
                "Archive01Icon",
                t.tr("No archived sessions", "暂无已归档会话"),
                t.tr(
                    "Sessions you archive from the sidebar or session menu appear here and can be reopened anytime.",
                    "在侧栏或会话菜单中归档的会话会显示在这里，可随时恢复并重新打开。",
                ),
                None,
            )
        } else {
            render_archived_session_rows(this, &archived_rows, true, cx)
        };

        return col()
            .child(subpage_header(
                t,
                "back-from-archived",
                t.tr("Storage", "存储"),
                t.tr("Archived sessions", "已归档会话"),
                t.tr(
                    "Archived sessions in this workbench. Reopen any session to continue chatting.",
                    "当前工作台内已归档的真实会话，点击「重新打开」即可恢复并回到对话。",
                ),
                cx,
                |this, _, cx| {
                    this.settings.subpage = None;
                    this.settings.scroll_epoch += 1;
                    cx.notify();
                },
            ))
            .child(list_view);
    }

    let active_sessions = this.sessions.iter().filter(|s| !s.archived).count();
    let running_count = this
        .sessions
        .iter()
        .filter(|s| !s.archived && s.running)
        .count();
    let pinned_count = this
        .sessions
        .iter()
        .filter(|s| !s.archived && s.pinned)
        .count();
    let arch_count = archived_rows.len();

    let live_summary = if t.zh {
        format!("{active_sessions} 个活跃 · {running_count} 个运行中 · {pinned_count} 个置顶")
    } else {
        format!("{active_sessions} active · {running_count} running · {pinned_count} pinned")
    };
    let arch_meta = if arch_count == 0 {
        t.tr("None", "暂无").to_owned()
    } else if t.zh {
        format!("{arch_count} 项")
    } else {
        format!("{arch_count}")
    };

    let mut sessions_card = card(t, false).child(nav_row(
        t,
        ("storage-sessions", true),
        Some(icon("Archive01Icon", 16., t.c("shell-muted")).into_any_element()),
        (
            t.tr("Archived sessions", "已归档会话"),
            Some(if arch_count == 0 {
                t.tr(
                    "No sessions are archived right now.",
                    "当前没有已归档的会话。",
                )
            } else {
                t.tr(
                    "Restore or reopen archived workbench sessions.",
                    "恢复或直接重新打开已归档的工作台会话。",
                )
            }),
        ),
        Some(&arch_meta),
        cx,
        |this, _, cx| {
            this.settings.subpage = Some(SubPage::ArchivedSessions);
            this.settings.scroll_epoch += 1;
            cx.notify();
        },
    ));

    if !archived_rows.is_empty() {
        sessions_card = sessions_card.child(render_archived_session_rows(
            this,
            &archived_rows,
            false,
            cx,
        ));
    }

    let storage_categories: [(&str, &str, &str, &str, bool); 5] = [
        (
            "Rotated logs",
            "历史轮转日志",
            "Closed archived log files; active log is untouched.",
            "已关闭的轮转归档日志，不影响正在写入的当前日志文件。",
            false,
        ),
        (
            "Caches",
            "浏览器与 HTTP 缓存",
            "Disk, shader, and update caches; cookies and sign-ins stay intact.",
            "磁盘、着色器与更新缓存，保留所有 Cookie 与网站登录态。",
            false,
        ),
        (
            "Stale update packages",
            "旧版安装与更新残留包",
            "Superseded installers and partial downloads.",
            "已被当前版本替代的旧安装包与残缺下载文件。",
            false,
        ),
        (
            "Full-text search index (search.db)",
            "全文检索索引（search.db）",
            "Rebuild and compact losslessly from threads.db.",
            "基于 threads.db 在线无损重建压缩搜索库。",
            false,
        ),
        (
            "Session history database (threads.db)",
            "会话历史数据库（threads.db）",
            "Stores conversation text and tool history; read-only and never modified.",
            "保存会话正文与工具调用历史，受保护绝不删改或截断。",
            true,
        ),
    ];

    let mut storage_card = card(t, false).child(setting_row(
        t,
        "storage-scan",
        flashed,
        true,
        t.tr("Storage scan & safe cleanup", "存储空间扫描与安全清理"),
        Some(t.tr(
            "Scan regenerable logs, caches, old installers, and search indexes without touching session history.",
            "扫描可安全再生的日志、缓存、旧版更新包与搜索索引，一键在线无损释放磁盘空间，绝不影响对话历史。",
        )),
        secondary_btn(
            t,
            "btn-clear-scratch",
            if this.settings.scratch_cleared {
                t.tr("Rescan", "重新扫描")
            } else {
                t.tr("Safe clean", "一键安全清理")
            },
            Some("Delete02Icon"),
            cx,
            |this, _, cx| {
                this.settings.scratch_cleared = !this.settings.scratch_cleared;
                let msg = this.theme.tr(
                    "Storage safe cleanup UI placeholder.",
                    "安全清理完成（UI 占位：未改动磁盘文件）。",
                );
                this.notice(msg, cx);
                cx.notify();
            },
        ),
    ));
    for (idx, (en_n, zh_n, en_d, zh_d, protected)) in storage_categories.into_iter().enumerate() {
        storage_card = storage_card.child(
            row()
                .id(("storage-cat", idx))
                .min_h(px(50.))
                .px(px(16.))
                .py(px(8.))
                .gap(px(12.))
                .justify_between()
                .border_t_1()
                .border_color(t.c("border-subtle"))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(t.ui - 0.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.c("shell-ink"))
                                .child(t.tr(en_n, zh_n)),
                        )
                        .child(
                            div()
                                .text_size(px(t.ui - 1.5))
                                .text_color(t.c("shell-muted"))
                                .child(t.tr(en_d, zh_d)),
                        ),
                )
                .child(status_pill(
                    t,
                    if protected {
                        PillTone::Accent
                    } else {
                        PillTone::Neutral
                    },
                    if protected {
                        t.tr("Protected", "受保护 · 不清理")
                    } else {
                        t.tr("Clean", "无需清理")
                    },
                )),
        );
    }

    col()
        .child(page_header(
            t,
            t.tr("Storage", "存储"),
            t.tr(
                "Archived sessions, where scratch sessions put files, and the space Kettu uses on this computer.",
                "已归档会话、没有项目的会话把文件放在哪，以及 Kettu 在这台电脑上占的空间。",
            ),
        ))
        .child(first_group_head(
            t,
            t.tr("Sessions", "会话"),
            Some(arch_count),
            None,
            None,
        ))
        .child(sessions_card.child(setting_row(
            t,
            "storage-scratch-root",
            flashed,
            false,
            t.tr("Default folder for scratch sessions", "无项目会话默认目录"),
            Some(t.tr(
                "Root path for new scratch sessions; existing sessions stay where they are.",
                "新建无项目（Scratch）会话时默认创建工作目录的根路径，仅作用于新建会话。",
            )),
            row()
                .gap(px(8.))
                .child(status_pill(
                    t,
                    PillTone::Neutral,
                    t.tr("Default (data folder)", "默认（数据文件夹内）"),
                ))
                .child(secondary_btn(
                    t,
                    "btn-scratch-choose",
                    t.tr("Choose…", "选择…"),
                    None,
                    cx,
                    |this, _, cx| {
                        let msg = this.theme.tr(
                            "Scratch folder picker UI placeholder.",
                            "无项目会话目录选择 UI 占位。",
                        );
                        this.notice(msg, cx);
                    },
                )),
        )))
        .child(group_head(
            t,
            t.tr("Storage space", "存储空间"),
            None,
            None,
            None,
        ))
        .child(storage_card)
        .child(card(t, false).child(setting_row(
            t,
            "storage-data-folder",
            flashed,
            true,
            t.tr("Data folder", "数据文件夹"),
            Some(&live_summary),
            secondary_btn(
                t,
                "btn-open-data-folder",
                t.tr("Show in file manager", "在文件管理器中显示"),
                Some("Folder01Icon"),
                cx,
                |this, _, cx| {
                    let msg = this.theme.tr(
                        "Data folder reveal UI placeholder.",
                        "打开数据文件夹 UI 占位。",
                    );
                    this.notice(msg, cx);
                },
            ),
        )))
        .child(group_head(
            t,
            t.tr("Danger", "危险操作"),
            None,
            None,
            None,
        ))
        .child(card(t, false).child(setting_row(
            t,
            "storage-remove-sessions",
            flashed,
            true,
            t.tr("Remove all sessions from Kettu", "从 Kettu 中移除所有会话"),
            Some(t.tr(
                "Clears the list. Each agent's own conversation history stays on disk.",
                "清空列表。智能体自己的对话记录会保留。",
            )),
            danger_btn(
                t,
                "btn-remove-all-sessions",
                t.tr("Remove all…", "移除所有会话…"),
                false,
                cx,
                |this, _, cx| {
                    let msg = this.theme.tr(
                        "Remove all sessions UI placeholder.",
                        "移除所有会话 UI 占位：未删除任何会话。",
                    );
                    this.notice(msg, cx);
                },
            ),
        )))
}

fn render_archived_session_rows(
    this: &Workbench,
    archived_rows: &[(usize, &'static str, String, String, usize)],
    standalone_card: bool,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let mut container = if standalone_card {
        card(t, true)
    } else {
        col()
    };

    for (pos, (session_idx, mark, title, project, msg_count)) in
        archived_rows.iter().cloned().enumerate()
    {
        let meta = if t.zh {
            format!("{project} · {msg_count} 条消息")
        } else {
            format!("{project} · {msg_count} messages")
        };

        container = container.child(
            row()
                .id(("archived-session-row", session_idx))
                .min_h(px(56.))
                .py(px(10.))
                .pl(px(16.))
                .pr(px(12.))
                .gap(px(12.))
                .justify_between()
                .when(!standalone_card || pos > 0, |el| {
                    el.border_t_1().border_color(t.c("border-subtle"))
                })
                .child(
                    row()
                        .id(("archived-session-open", session_idx))
                        .cursor_pointer()
                        .flex_1()
                        .min_w_0()
                        .gap(px(10.))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(s) = this.sessions.get_mut(session_idx) {
                                s.archived = false;
                            }
                            this.open_session(session_idx, window, cx);
                        }))
                        .child(icon(mark, 16., t.c("shell-ink")))
                        .child(
                            col()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_size(px(t.ui))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("shell-strong"))
                                        .truncate()
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_size(px(t.ui - 1.))
                                        .text_color(t.c("shell-muted"))
                                        .truncate()
                                        .child(meta),
                                ),
                        ),
                )
                .child(
                    row()
                        .flex_shrink_0()
                        .gap(px(6.))
                        .child(ghost_btn(
                            t,
                            ("btn-unarchive-keep", session_idx),
                            t.tr("Restore", "恢复"),
                            cx,
                            move |this, _, cx| {
                                if let Some(s) = this.sessions.get_mut(session_idx) {
                                    s.archived = false;
                                }
                                cx.notify();
                            },
                        ))
                        .child(secondary_btn(
                            t,
                            ("btn-reopen-archived", session_idx),
                            t.tr("Reopen", "重新打开"),
                            None,
                            cx,
                            move |this, window, cx| {
                                if let Some(s) = this.sessions.get_mut(session_idx) {
                                    s.archived = false;
                                }
                                this.open_session(session_idx, window, cx);
                            },
                        )),
                ),
        );
    }

    container
}

pub(crate) fn render_advanced_page(
    this: &mut Workbench,
    proxy_url: &Entity<InputState>,
    proxy_bypass: &Entity<InputState>,
    cx: &mut Context<Workbench>,
) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();
    let mode = this.settings.proxy_mode;

    let proxy_seg = segmented(
        t,
        "seg-proxy-mode",
        mode,
        &[
            (ProxyMode::System, t.tr("Environment", "系统环境")),
            (ProxyMode::Direct, t.tr("Direct", "直连")),
            (ProxyMode::Custom, t.tr("Custom", "自定义")),
        ],
        cx,
        |this, m, _, cx| {
            this.settings.proxy_mode = m;
            cx.notify();
        },
    );

    let custom_fields = col()
        .gap(px(10.))
        .child(
            col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("HTTP / SOCKS5 proxy URL", "HTTP / SOCKS5 代理地址")),
                )
                .child(
                    row()
                        .h(px(34.))
                        .px(px(10.))
                        .rounded(px(8.))
                        .bg(t.c("bg-app"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .child(
                            Input::new(proxy_url)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .px_0()
                                .py_0()
                                .w_full()
                                .font_family("JetBrains Mono")
                                .text_size(px(t.ui - 0.5))
                                .text_color(t.c("shell-ink")),
                        ),
                ),
        )
        .child(
            col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(t.ui - 1.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.c("shell-muted"))
                        .child(t.tr("Bypass hosts (NO_PROXY)", "绕过代理的地址列表 (NO_PROXY)")),
                )
                .child(
                    row()
                        .h(px(34.))
                        .px(px(10.))
                        .rounded(px(8.))
                        .bg(t.c("bg-app"))
                        .border_1()
                        .border_color(t.c("border-default"))
                        .child(
                            Input::new(proxy_bypass)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .px_0()
                                .py_0()
                                .w_full()
                                .font_family("JetBrains Mono")
                                .text_size(px(t.ui - 0.5))
                                .text_color(t.c("shell-ink")),
                        ),
                ),
        );

    let browser_proxy_seg = segmented(
        t,
        "seg-browser-proxy-mode",
        this.settings.browser_proxy_mode,
        &[
            (0usize, t.tr("Follow global", "跟随全局")),
            (1, t.tr("Direct", "不使用代理")),
            (2, t.tr("Custom", "自定义")),
        ],
        cx,
        |this, val, _, cx| {
            this.settings.browser_proxy_mode = val;
            cx.notify();
        },
    );

    col()
        .child(page_header(
            t,
            t.tr("Advanced", "高级"),
            t.tr("Network proxy and diagnostics.", "网络代理和诊断。"),
        ))
        .child(first_group_head(
            t,
            t.tr("Network", "网络"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "advanced-proxy",
                    flashed,
                    true,
                    t.tr("Proxy", "代理"),
                    Some(t.tr(
                        "Used by agents, npx, and updates.",
                        "用于智能体、npx 和更新。",
                    )),
                    proxy_seg,
                ))
                .when(mode == ProxyMode::Custom, |el| {
                    el.child(setting_block_row(
                        t,
                        ("advanced-proxy-custom", flashed, false),
                        (t.tr("Custom proxy endpoint", "自定义代理服务器参数"), None),
                        None,
                        custom_fields,
                    ))
                })
                .child(setting_row(
                    t,
                    "advanced-proxy-browser",
                    flashed,
                    false,
                    t.tr("Built-in browser proxy", "内置浏览器代理"),
                    Some(t.tr(
                        "Applies only to Kettu's built-in browser; does not affect agents, npx, or updates.",
                        "仅作用于 Kettu 内置浏览器，不影响智能体、npx 和更新。",
                    )),
                    browser_proxy_seg,
                )),
        )
        .child(group_head(
            t,
            t.tr("Diagnostics & data", "诊断与数据"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "advanced-report",
                    flashed,
                    true,
                    t.tr("Report a problem", "报告问题"),
                    Some(t.tr(
                        "Package logs and settings into a zip you can inspect file by file before saving.",
                        "把日志和设置打包成 zip，保存前可以逐个文件查看。",
                    )),
                    secondary_btn(
                        t,
                        "btn-report-problem",
                        t.tr("Report a problem…", "报告问题…"),
                        None,
                        cx,
                        |this, _, cx| {
                            let msg = this.theme.tr(
                                "Problem report packager UI placeholder.",
                                "问题报告打包 UI 占位。",
                            );
                            this.notice(msg, cx);
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "advanced-logs",
                    flashed,
                    false,
                    t.tr("Logs", "日志"),
                    Some(t.tr(
                        "What Kettu did, kept for 14 days with secrets redacted and no conversation text.",
                        "Kettu 做过什么，保留 14 天，密钥已隐去，不含对话内容。",
                    )),
                    secondary_btn(
                        t,
                        "btn-open-logs",
                        t.tr("Show folder", "打开文件夹"),
                        Some("Folder01Icon"),
                        cx,
                        |this, _, cx| {
                            let msg = this.theme.tr(
                                "Logs folder UI placeholder.",
                                "打开日志文件夹 UI 占位。",
                            );
                            this.notice(msg, cx);
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "advanced-record-steps",
                    flashed,
                    false,
                    t.tr("Record reproduction steps", "录制复现步骤"),
                    Some(t.tr(
                        "Turn on verbose logging while reproducing an issue (up to 30 min) and report only that window.",
                        "重现问题时打开详细记录，最长 30 分钟，结束后只报告这段时间。",
                    )),
                    secondary_btn(
                        t,
                        "btn-record-steps",
                        if this.settings.record_steps_active {
                            t.tr("Stop & report", "结束并报告")
                        } else {
                            t.tr("Start recording", "开始录制")
                        },
                        None,
                        cx,
                        |this, _, cx| {
                            this.settings.record_steps_active = !this.settings.record_steps_active;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "advanced-diagnostics",
                    flashed,
                    false,
                    t.tr("Detailed records", "详细记录"),
                    Some(t.tr(
                        "Log full messages exchanged with agents (prompts, code, and tool outputs). Turns off automatically after 24 hours.",
                        "连同和智能体来往的完整消息一起记下：提示词、代码和工具输出。24 小时后自动关闭。",
                    )),
                    switch_btn(
                        t,
                        "sw-diag-logs",
                        this.settings.detailed_diagnostics,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.detailed_diagnostics =
                                !this.settings.detailed_diagnostics;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "advanced-debug-mode",
                    flashed,
                    false,
                    t.tr("Debug mode", "调试模式"),
                    Some(t.tr(
                        "Open local debug ports for one run so developers can inspect Kettu at runtime.",
                        "只在一次运行里打开这台电脑上的调试端口，方便开发者查看 Kettu 运行时的情况。",
                    )),
                    switch_btn(
                        t,
                        "sw-debug-mode",
                        this.settings.debug_mode,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.debug_mode = !this.settings.debug_mode;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "advanced-copy-env",
                    flashed,
                    false,
                    t.tr("Diagnostic environment summary", "运行环境诊断摘要"),
                    Some(t.tr(
                        "Copy theme, scale, and GPUI build info to the system clipboard.",
                        "将当前主题、字号缩放与 GPUI 构建信息复制到剪贴板。",
                    )),
                    secondary_btn(
                        t,
                        "btn-copy-diag",
                        t.tr("Copy summary", "复制摘要"),
                        Some("Copy01Icon"),
                        cx,
                        |this, _, cx| {
                            let summary = diagnostics(
                                this.theme.zh,
                                this.theme.dark,
                                ServiceStatus::current(this),
                            );
                            cx.write_to_clipboard(ClipboardItem::new_string(summary));
                            let msg = this.theme.tr(
                                "Copied diagnostic summary to clipboard.",
                                "已将运行环境诊断摘要复制到剪贴板。",
                            );
                            this.notice(msg, cx);
                        },
                    ),
                )),
        )
}

pub(crate) fn render_updates_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();
    let checks = this.settings.update_checks_run;

    let channel_seg = segmented(
        t,
        "seg-release-channel",
        this.settings.beta_channel,
        &[
            (false, t.tr("Stable", "正式更新")),
            (true, t.tr("Beta", "测试更新")),
        ],
        cx,
        |this, beta, _, cx| {
            this.settings.beta_channel = beta;
            cx.notify();
        },
    );

    let source_seg = segmented(
        t,
        "seg-update-source",
        this.settings.update_mirror,
        &[
            (false, t.tr("Auto", "自动")),
            (true, t.tr("GitHub only", "仅 GitHub")),
        ],
        cx,
        |this, mirror, _, cx| {
            this.settings.update_mirror = mirror;
            cx.notify();
        },
    );

    let status_line = if checks == 0 {
        if t.zh {
            format!("当前版本 {KETTU_APP_VERSION} · 原生 GPUI")
        } else {
            format!("Current version {KETTU_APP_VERSION} · Native GPUI")
        }
    } else if t.zh {
        format!("已是最新版本（{KETTU_APP_VERSION}）· 已检查 {checks} 次")
    } else {
        format!("Up to date ({KETTU_APP_VERSION}) · checked {checks}x")
    };

    col()
        .child(page_header(
            t,
            t.tr("Updates", "更新"),
            t.tr(
                "Manage Kettu and agent Harness updates for this computer and paired devices, plus automatic update preferences.",
                "管理本机与已配对电脑的 Kettu 及智能体 Harness 更新，以及自动更新偏好。",
            ),
        ))
        .child(
            card(t, true).child(
                row()
                    .p(px(16.))
                    .gap(px(14.))
                    .justify_between()
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(12.))
                            .child(
                                img("kettu-apple-touch-icon.png")
                                    .w(px(40.))
                                    .h(px(40.))
                                    .rounded(px(10.)),
                            )
                            .child(
                                col()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        row()
                                            .gap(px(8.))
                                            .child(
                                                div()
                                                    .text_size(px(t.ui + 1.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.c("shell-strong"))
                                                    .child(format!("Kettu {KETTU_APP_VERSION}")),
                                            )
                                            .child(status_pill(
                                                t,
                                                PillTone::Success,
                                                t.tr("Up to date", "已是最新版本"),
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(t.ui - 1.))
                                            .text_color(t.c("shell-muted"))
                                            .child(status_line),
                                    ),
                            ),
                    )
                    .child(primary_btn(
                        t,
                        "btn-check-updates",
                        t.tr("Check for updates", "检查更新"),
                        Some("RefreshIcon"),
                        cx,
                        |this, _, cx| {
                            this.settings.update_checks_run += 1;
                            let msg = this.theme.tr(
                                "Update check UI placeholder — native updater is not yet wired.",
                                "检查更新 UI 占位：原生更新服务尚未接入。",
                            );
                            this.notice(msg, cx);
                            cx.notify();
                        },
                    )),
            ),
        )
        .child(group_head(
            t,
            t.tr("Update preferences", "更新偏好"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "updates-channel",
                    flashed,
                    true,
                    t.tr("Release channel", "更新通道"),
                    Some(t.tr(
                        "Try upcoming features early; applies to this computer only and does not sync.",
                        "提前体验新功能并参与版本稳定确认；仅对本机生效，不跨设备同步。",
                    )),
                    channel_seg,
                ))
                .child(setting_row(
                    t,
                    "updates-auto-download",
                    flashed,
                    false,
                    t.tr("Automatic updates", "自动更新"),
                    Some(t.tr(
                        "When new versions download and install.",
                        "新版本何时下载、何时安装。",
                    )),
                    switch_btn(
                        t,
                        "sw-auto-updates",
                        this.settings.auto_download_updates,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.auto_download_updates =
                                !this.settings.auto_download_updates;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "updates-source",
                    flashed,
                    false,
                    t.tr("Download source", "下载来源"),
                    Some(t.tr(
                        "Auto picks the fastest route and falls back to GitHub; GitHub only connects directly to GitHub.",
                        "按最快的线路下载，连不上时退回 GitHub；或仅从 GitHub 检查和下载。",
                    )),
                    source_seg,
                ))
                .child(setting_row(
                    t,
                    "updates-extensions",
                    flashed,
                    false,
                    t.tr("Auto-update safe extensions", "自动更新安全扩展"),
                    Some(t.tr(
                        "Automatically update skills, themes, and plugins whose permissions have not changed, keeping a rollback copy.",
                        "在后台自动更新技能、主题与权限未变化的插件，并保留回退版本。",
                    )),
                    switch_btn(
                        t,
                        "sw-auto-ext-updates",
                        this.settings.auto_update_extensions,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.auto_update_extensions =
                                !this.settings.auto_update_extensions;
                            cx.notify();
                        },
                    ),
                )),
        )
}

const KETTU_APP_VERSION: &str = env!("KETTU_APP_VERSION");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ServiceStatus {
    Connected,
    Connecting,
    Disconnected,
    Error,
}

impl ServiceStatus {
    fn current(this: &Workbench) -> Self {
        if this
            .live
            .as_ref()
            .is_some_and(|state| state.error.is_some())
        {
            Self::Error
        } else if this.host.as_ref().is_none_or(|host| host.disconnected()) {
            Self::Disconnected
        } else if this.live_settings.failed {
            Self::Error
        } else if this.services_ready() && this.live_settings.loaded() {
            Self::Connected
        } else {
            Self::Connecting
        }
    }

    fn label(self, t: crate::ui::Theme) -> &'static str {
        match self {
            Self::Connected => t.tr("Connected", "已连接"),
            Self::Connecting => t.tr("Connecting", "连接中"),
            Self::Disconnected => t.tr("Disconnected", "已断开"),
            Self::Error => t.tr("Error", "连接异常"),
        }
    }
}

// No host payloads, paths, user-provided strings or logs on the clipboard.
fn diagnostics(zh: bool, dark: bool, status: ServiceStatus) -> String {
    let language = if zh { "zh-CN" } else { "en" };
    let theme = if dark { "dark" } else { "light" };
    let service = match status {
        ServiceStatus::Connected => "connected",
        ServiceStatus::Connecting => "connecting",
        ServiceStatus::Disconnected => "disconnected",
        ServiceStatus::Error => "error",
    };
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    format!(
        "Kettu {KETTU_APP_VERSION}\nPlatform: {os}/{arch}\nRuntime: Rust + GPUI\nLanguage: {language}\nTheme: {theme}\nLocal service: {service}"
    )
}

pub(crate) fn render_about_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();

    col()
        .child(page_header(
            t,
            t.tr("About", "关于"),
            t.tr(
                "Version details, open-source license, community links, and support contact.",
                "版本构建信息、开源许可证、社区反馈入口与支持联系方式。",
            ),
        ))
        .child(
            card(t, true).child(
                row()
                    .p(px(18.))
                    .gap(px(14.))
                    .justify_between()
                    .child(
                        row()
                            .gap(px(14.))
                            .child(
                                img("kettu-apple-touch-icon.png")
                                    .w(px(48.))
                                    .h(px(48.))
                                    .rounded(px(12.)),
                            )
                            .child(
                                col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .font_family("Manrope")
                                            .text_size(px(18.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(t.c("shell-strong"))
                                            .child("Kettu"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(t.ui - 0.5))
                                            .text_color(t.c("shell-muted"))
                                            .child(format!(
                                                "{} {KETTU_APP_VERSION} · Rust + GPUI",
                                                t.tr("Version", "版本")
                                            )),
                                    ),
                            ),
                    )
                    .child(secondary_btn(
                        t,
                        "btn-copy-version",
                        t.tr("Copy version", "复制版本"),
                        Some("Copy01Icon"),
                        cx,
                        |this, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(format!(
                                "Kettu {KETTU_APP_VERSION} (Rust + GPUI)"
                            )));
                            let msg = this.theme.tr(
                                "Copied version string to clipboard.",
                                "已复制版本号信息到剪贴板。",
                            );
                            this.notice(msg, cx);
                        },
                    )),
            ),
        )
        .child(group_head(t, t.tr("Updates", "更新"), None, None, None))
        .child(
            card(t, false)
                .child(nav_row(
                    t,
                    ("about-jump-updates", true),
                    Some(icon("RefreshIcon", 16., t.c("shell-muted")).into_any_element()),
                    (
                        t.tr("Updates", "更新"),
                        Some(&format!(
                            "{} {KETTU_APP_VERSION}",
                            t.tr("Current version", "当前版本")
                        )),
                    ),
                    Some(t.tr("View updates", "查看更新")),
                    cx,
                    |this, _, cx| {
                        this.settings.open_section(SectionId::Updates);
                        cx.notify();
                    },
                ))
                .when(this.live.is_some(), |el| {
                    let status = ServiceStatus::current(this);
                    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
                    el.child(setting_row(
                        t,
                        "about-diagnostics",
                        flashed,
                        false,
                        t.tr("Local service", "本机服务"),
                        Some(&format!("{} · {os}/{arch} · Rust + GPUI", status.label(t))),
                        secondary_btn(
                            t,
                            "btn-copy-about-diagnostics",
                            t.tr("Copy diagnostics", "复制诊断摘要"),
                            Some("Copy01Icon"),
                            cx,
                            |this, _, cx| {
                                let summary = diagnostics(
                                    this.theme.zh,
                                    this.theme.dark,
                                    ServiceStatus::current(this),
                                );
                                cx.write_to_clipboard(ClipboardItem::new_string(summary));
                                this.notice(
                                    this.theme.tr(
                                        "Copied version, platform, language, theme and service status.",
                                        "已复制版本、平台、语言、主题和服务状态。",
                                    ),
                                    cx,
                                );
                            },
                        ),
                    ))
                }),
        )
        .child(group_head(
            t,
            t.tr("Contact us", "联系我们"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "about-issues",
                    flashed,
                    true,
                    t.tr("Issues & suggestions", "问题和建议"),
                    Some(t.tr(
                        "Open an issue on GitHub in any language.",
                        "在 GitHub 上提 issue，用什么语言都可以。",
                    )),
                    secondary_btn(
                        t,
                        "btn-about-issue",
                        t.tr("New issue", "新建 issue"),
                        Some("ArrowUpRight01Icon"),
                        cx,
                        |this, _, cx| {
                            let msg = this.theme.tr(
                                "GitHub issue link UI placeholder.",
                                "GitHub issue 入口 UI 占位。",
                            );
                            this.notice(msg, cx);
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "about-contact",
                    flashed,
                    false,
                    t.tr("Email", "邮箱"),
                    Some("hello@kettu.sh"),
                    secondary_btn(
                        t,
                        "btn-copy-email",
                        t.tr("Copy email address", "复制邮箱地址"),
                        Some("Copy01Icon"),
                        cx,
                        |this, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(
                                "hello@kettu.sh".to_owned(),
                            ));
                            let msg = this.theme.tr(
                                "Copied hello@kettu.sh to clipboard.",
                                "已将 hello@kettu.sh 复制到剪贴板。",
                            );
                            this.notice(msg, cx);
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "about-x",
                    flashed,
                    false,
                    "X",
                    Some("@KettuAI"),
                    secondary_btn(
                        t,
                        "btn-about-x",
                        t.tr("Follow", "关注"),
                        Some("ArrowUpRight01Icon"),
                        cx,
                        |this, _, cx| {
                            let msg = this.theme.tr(
                                "@KettuAI link UI placeholder.",
                                "@KettuAI 入口 UI 占位。",
                            );
                            this.notice(msg, cx);
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "about-wechat",
                    flashed,
                    false,
                    t.tr("WeChat group", "微信群"),
                    Some(t.tr(
                        "Share experiences and feedback with other users and the team.",
                        "和其他用户、团队交流使用体验和反馈。",
                    )),
                    secondary_btn(
                        t,
                        "btn-about-wechat",
                        t.tr("Join", "加入"),
                        None,
                        cx,
                        |this, _, cx| {
                            let msg = this.theme.tr(
                                "WeChat group QR UI placeholder.",
                                "微信群二维码 UI 占位。",
                            );
                            this.notice(msg, cx);
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "about-info",
                    flashed,
                    false,
                    t.tr("Open-source license", "开源许可证"),
                    Some(t.tr(
                        "Licensed under GNU AGPL-3.0 with the affectUI exception.",
                        "遵循 GNU AGPL-3.0 协议（含 affectUI 附加许可例外）。",
                    )),
                    status_pill(t, PillTone::Neutral, "AGPL-3.0"),
                )),
        )
}

#[cfg(test)]
mod about_tests {
    use super::*;

    #[test]
    fn diagnostic_clipboard_only_contains_public_runtime_fields() {
        let os = std::env::consts::OS;
        let arch = std::env::consts::ARCH;
        for (status, code) in [
            (ServiceStatus::Connected, "connected"),
            (ServiceStatus::Connecting, "connecting"),
            (ServiceStatus::Disconnected, "disconnected"),
            (ServiceStatus::Error, "error"),
        ] {
            assert_eq!(
                diagnostics(true, true, status),
                format!(
                    "Kettu {KETTU_APP_VERSION}\nPlatform: {os}/{arch}\nRuntime: Rust + GPUI\nLanguage: zh-CN\nTheme: dark\nLocal service: {code}"
                )
            );
            assert!(diagnostics(false, false, status).contains("\nLanguage: en\nTheme: light\n"));
        }
    }
}
