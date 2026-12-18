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
        inline_select_menu, isolation_banner, nav_row, page_header, primary_btn, secondary_btn,
        segmented, select_trigger, setting_block_row, setting_row, status_pill, subpage_header,
        switch_btn,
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

    col()
        .child(page_header(
            t,
            t.tr("Remote control", "远程控制"),
            t.tr(
                "Encrypted pairing for phones and other computers over LAN, Tailscale, or relay.",
                "通过局域网、Tailscale 或中继服务器为手机与其他电脑提供加密连接。",
            ),
        ))
        .child(
            card(t, true)
                .child(setting_row(
                    t,
                    "remote-access",
                    flashed,
                    true,
                    t.tr("Allow remote connections", "允许远程连接"),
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
                .child(setting_row(
                    t,
                    "remote-lan",
                    flashed,
                    false,
                    t.tr("Direct LAN & Tailscale listener", "局域网与 Tailscale 直连"),
                    Some(t.tr(
                        "Socket listener is not bound in isolated UI mode.",
                        "本地隔离预览模式下不绑定真实网络监听端口。",
                    )),
                    status_pill(
                        t,
                        if remote_on {
                            PillTone::Warning
                        } else {
                            PillTone::Neutral
                        },
                        if remote_on {
                            t.tr("Isolated (no port)", "隔离预览（未绑端口）")
                        } else {
                            t.tr("Not listening", "未启用")
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "remote-relay",
                    flashed,
                    false,
                    t.tr("Kettu cloud relay", "Kettu 云中继"),
                    Some(if cloud_on {
                        t.tr(
                            "Reachable outside home/office networks once signed in.",
                            "登录后可在跨网段环境下建立端到端加密中继。",
                        )
                    } else {
                        t.tr(
                            "Disabled because Kettu cloud is turned off in Account.",
                            "已在「账号」中关闭 Kettu 云服务，当前仅限纯本地模式。",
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
                .child(nav_row(
                    t,
                    ("remote-this-computer", false),
                    Some(icon(host_os_mark(), 16., t.c("shell-ink")).into_any_element()),
                    (
                        t.tr("This computer", "本机"),
                        Some(t.tr(
                            "Host identity and platform summary.",
                            "查看本机名称与运行环境信息。",
                        )),
                    ),
                    Some(&host_name),
                    cx,
                    |this, _, cx| {
                        this.settings.subpage = Some(SubPage::HostDetail);
                        this.settings.scroll_epoch += 1;
                        cx.notify();
                    },
                )),
        )
        .child(group_head(
            t,
            t.tr("Paired devices", "已配对设备"),
            Some(0),
            None,
            None,
        ))
        .child(empty_state_card(
            t,
            "SmartPhone01Icon",
            t.tr("No paired devices", "尚无已配对设备"),
            t.tr(
                "QR pairing requires a live remote-host process. In isolated UI mode no sockets or pairing tokens are opened.",
                "二维码配对需要真实 remote-host 进程；本地隔离阶段不启动网络监听或生成配对密钥。",
            ),
            Some(
                secondary_btn(
                    t,
                    "btn-pair-notice",
                    t.tr("Show pairing QR", "生成配对二维码"),
                    Some("ComputerPhoneSyncIcon"),
                    cx,
                    |this, _, cx| {
                        let msg = this.theme.tr(
                            "Isolated UI mode: remote-host daemon is not connected.",
                            "本地隔离模式：未连接真实 remote-host 守护进程，无法生成在线配对码。",
                        );
                        this.notice(msg, cx);
                    },
                )
                .into_any_element(),
            ),
        ))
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
        (0, "Claude Code", Some("Claude Agent SDK")),
        (1, "Codex", Some("codex app-server")),
        (2, "OpenCode", Some("OpenCode Server / ACP")),
    ];
    let default_name = default_opts[this.settings.default_agent_idx].1;

    let mut agents_card = card(t, false);
    for (idx, (name, mark, models)) in agents_meta.into_iter().enumerate() {
        let model_label = models[this.settings.agent_model_idx[idx].min(models.len() - 1)];
        agents_card = agents_card.child(nav_row(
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
                "Installed terminal coding agents, default model behavior, and session naming.",
                "本机编码智能体配置、默认模型策略与自动会话命名。",
            ),
        ))
        .child(first_group_head(
            t,
            t.tr("Coding agents", "编码智能体"),
            Some(3),
            None,
            None,
        ))
        .child(agents_card)
        .child(group_head(
            t,
            t.tr("Session defaults", "新会话默认策略"),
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
                    "agents-backup-limit",
                    flashed,
                    false,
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
                )),
        )
}

pub(crate) fn render_roles_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let templates: &[(&str, &str, &str, &str)] = &[
        (
            "Security Auditor",
            "安全审计员",
            "Inspect IPC boundaries, shell injection surfaces, and secret handling.",
            "重点审查 IPC 边界校验、命令注入风险与凭据泄漏。",
        ),
        (
            "UI Polish Specialist",
            "界面精修师",
            "Check light/dark token contrast, 60/120 Hz motion, and empty/error states.",
            "核查亮暗双主题语义令牌对比度、高帧率动效与空状态。",
        ),
        (
            "Verification Lead",
            "测试验收专家",
            "Design minimal failing regression tests for core protocol and data paths.",
            "为核心协议映射与存储边界设计最小复现回归测试。",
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
        .child(page_header(
            t,
            t.tr("Roles", "角色"),
            t.tr(
                "Reusable system personas and specialized instructions shared across agents.",
                "跨智能体复用的自定义角色提示词与专业分工模板。",
            ),
        ))
        .child(first_group_head(
            t,
            t.tr("Custom roles", "自定义角色"),
            Some(role_count),
            None,
            None,
        ))
        .child(roles_card)
        .child(group_head(
            t,
            t.tr("Starter templates", "预设角色模板"),
            None,
            None,
            None,
        ))
        .child(tpl_card)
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

    let mut grid = col().mt(px(16.)).gap(px(10.));
    for pair in [0usize, 2, 4] {
        let mut r = row().gap(px(10.)).items_stretch();
        for offset in 0..2 {
            let idx = pair + offset;
            let (name, glyph, en_p, zh_p) = items[idx];
            let enabled = this.settings.harness_enabled[idx];
            r = r.child(
                col()
                    .id(("harness-card", idx))
                    .cursor_pointer()
                    .flex_1()
                    .min_w_0()
                    .p(px(14.))
                    .gap(px(10.))
                    .justify_between()
                    .rounded(px(12.))
                    .bg(t.c("shell-card"))
                    .border_1()
                    .border_color(t.c("border-subtle"))
                    .hover(|s| s.border_color(t.c("border-strong")).bg(t.c("shell-hover")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.settings.subpage = Some(SubPage::HarnessDetail(idx));
                        this.settings.scroll_epoch += 1;
                        cx.notify();
                    }))
                    .child(
                        row()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                row()
                                    .gap(px(9.))
                                    .child(icon(glyph, 18., t.c("shell-ink")))
                                    .child(
                                        div()
                                            .text_size(px(t.ui))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.c("shell-strong"))
                                            .child(name),
                                    ),
                            )
                            .child(status_pill(
                                t,
                                if enabled {
                                    PillTone::Success
                                } else {
                                    PillTone::Neutral
                                },
                                if enabled {
                                    t.tr("Enabled", "已启用")
                                } else {
                                    t.tr("Paused", "已停用")
                                },
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(t.ui - 1.))
                            .line_height(px(17.))
                            .text_color(t.c("shell-muted"))
                            .child(t.tr(en_p, zh_p)),
                    ),
            );
        }
        grid = grid.child(r);
    }

    col()
        .child(page_header(
            t,
            t.tr("Harnesses", "Harness"),
            t.tr(
                "Runtime protocol bridges and CLI packages driving each coding agent.",
                "驱动各编码智能体的协议桥接层与本地 CLI 运行时状态。",
            ),
        ))
        .child(isolation_banner(
            t,
            t.tr(
                "No CLI installations or child processes run here",
                "不探测或安装本机 CLI 进程",
            ),
            t.tr(
                "Click any harness card to toggle its in-memory availability or inspect its protocol mode.",
                "点击任意卡片可查看协议接入方式或在内存中切换启用状态。",
            ),
        ))
        .child(grid)
}

pub(crate) fn render_providers_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let presets = [
        ("Anthropic API", "https://api.anthropic.com/v1"),
        ("OpenAI Compatible", "https://api.openai.com/v1"),
        ("OpenRouter", "https://openrouter.ai/api/v1"),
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
                            t.tr("No key", "未连接"),
                        ))
                        .child(secondary_btn(
                            t,
                            ("btn-provider-connect", idx),
                            t.tr("Configure", "配置"),
                            None,
                            cx,
                            move |this, _, cx| {
                                let msg = if this.theme.zh {
                                    format!("本地隔离模式：不读写 {name} API 密钥或系统钥匙串。")
                                } else {
                                    format!(
                                        "Isolated UI mode: {name} API keys and system keychain are not accessed."
                                    )
                                };
                                this.notice(msg, cx);
                            },
                        )),
                ),
        );
    }

    col()
        .child(page_header(
            t,
            t.tr("Model providers", "模型 API"),
            t.tr(
                "Custom API endpoints and local model gateways routed into supported agents.",
                "接入受支持智能体的自定义 API 端点与本地模型网关。",
            ),
        ))
        .child(empty_state_card(
            t,
            "PlugSocketIcon",
            t.tr(
                "No custom provider credentials stored",
                "未连接自定义模型 API",
            ),
            t.tr(
                "Secret storage and OS keychain reads are disabled in local isolated UI mode.",
                "本地隔离模式下已关闭密钥落盘与系统钥匙串读取。",
            ),
            None,
        ))
        .child(group_head(
            t,
            t.tr("Supported gateway templates", "受支持的网关模板"),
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
                "Durable cross-session project facts and user preferences maintained for agents.",
                "跨会话保留的项目长期事实与个人偏好记忆。",
            ),
        ))
        .child(
            card(t, true)
                .child(setting_row(
                    t,
                    "memory-layers",
                    flashed,
                    true,
                    t.tr("Enable cross-session memory", "启用跨会话记忆索引"),
                    Some(t.tr(
                        "Mount Kettu's Markdown memory index into supported agent sessions.",
                        "将项目与全局记忆索引注入受支持的智能体会话上下文。",
                    )),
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
                    "memory-auto-propose",
                    flashed,
                    false,
                    t.tr("Allow agents to save corrections", "允许智能体自动记录纠正事项"),
                    Some(t.tr(
                        "Show an inline Undo pill whenever an agent remembers a project convention.",
                        "当智能体保存新的项目约定时在对话流内展示可一键撤销提示。",
                    )),
                    switch_btn(
                        t,
                        "sw-mem-propose",
                        this.settings.memory_auto_save,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.memory_auto_save = !this.settings.memory_auto_save;
                            cx.notify();
                        },
                    ),
                )),
        )
        .child(group_head(
            t,
            t.tr("Project memory", "项目记忆"),
            Some(0),
            None,
            None,
        ))
        .child(empty_state_card(
            t,
            "Notebook01Icon",
            t.tr("No project memories connected", "未读取项目记忆文件"),
            t.tr(
                "Host memory directories are not read in local isolated UI mode.",
                "本地隔离预览模式不读取磁盘上的真实用户或项目记忆文件。",
            ),
            None,
        ))
        .child(group_head(
            t,
            t.tr("Global user memory", "全局用户记忆"),
            Some(0),
            None,
            None,
        ))
        .child(empty_state_card(
            t,
            "Notebook01Icon",
            t.tr("No global memories", "暂无全局记忆"),
            t.tr(
                "Cross-project personal preferences appear here once connected to a host.",
                "连接真实 agent-host 后，跨项目通用的个人偏好将显示在此处。",
            ),
            None,
        ))
}

pub(crate) fn render_workflows_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();

    col()
        .child(page_header(
            t,
            t.tr("Workflows", "工作流"),
            t.tr(
                "Project skills, slash commands, and scheduled routine execution rules.",
                "项目级技能指令、斜杠命令与定时任务执行规则。",
            ),
        ))
        .child(
            card(t, true)
                .child(setting_row(
                    t,
                    "workflows-skills",
                    flashed,
                    true,
                    t.tr("Discover workspace SKILL.md files", "自动加载项目 SKILL.md 技能"),
                    Some(t.tr(
                        "Expose `.agents/skills` and user skills as slash commands in the composer.",
                        "自动扫描工作区技能目录并在输入框斜杠菜单中提供补全。",
                    )),
                    switch_btn(
                        t,
                        "sw-wf-skills",
                        this.settings.workflow_skills,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.workflow_skills = !this.settings.workflow_skills;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "workflows-hot-reload",
                    flashed,
                    false,
                    t.tr("Hot-reload edited skill files", "技能文件变更时自动热重载"),
                    Some(t.tr(
                        "Refresh skill instructions on the next turn without restarting sessions.",
                        "修改 SKILL.md 后在下一回合立即生效，无需重启会话。",
                    )),
                    switch_btn(
                        t,
                        "sw-wf-reload",
                        this.settings.workflow_hot_reload,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.workflow_hot_reload = !this.settings.workflow_hot_reload;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "workflows-open-routines",
                    flashed,
                    false,
                    t.tr("Scheduled routines", "定时任务"),
                    Some(t.tr(
                        "Inspect recurring prompts and run history on the Routines page.",
                        "前往「定时任务」页面查看周期性任务与运行历史。",
                    )),
                    secondary_btn(
                        t,
                        "btn-open-routines",
                        t.tr("Open Routines", "打开定时任务"),
                        Some("ArrowUpRight01Icon"),
                        cx,
                        |this, window, cx| {
                            this.close_settings(window, cx);
                            this.navigate(Page::Routines, window, cx);
                        },
                    ),
                )),
        )
}

pub(crate) fn render_bots_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();

    let conc_seg = segmented(
        t,
        "seg-bot-conc",
        this.settings.bot_concurrency,
        &[(1u8, "1"), (2, "2"), (4, "4")],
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
                "Long-lived autonomous coordinators, turn concurrency, and inbox handoff.",
                "常驻自主协调助手、并发回合上限与阻塞转交规则。",
            ),
        ))
        .child(
            card(t, true)
                .child(setting_row(
                    t,
                    "bots-autonomy",
                    flashed,
                    true,
                    t.tr("Maximum concurrent Bot turns", "最大并发执行回合数"),
                    Some(t.tr(
                        "Cap parallel autonomous worker sessions running on this computer.",
                        "限制同一时刻在本机并行运行的自动化助手会话数量。",
                    )),
                    conc_seg,
                ))
                .child(setting_row(
                    t,
                    "bots-handoff",
                    flashed,
                    false,
                    t.tr(
                        "Escalate blocked turns to inbox",
                        "遇到权限或追问阻塞时转交收件箱",
                    ),
                    Some(t.tr(
                        "Surface an attention card whenever an autonomous Bot needs your decision.",
                        "当自动化任务需要人工确认时在侧边栏高亮提醒。",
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
                ))
                .child(setting_row(
                    t,
                    "bots-auto-archive",
                    flashed,
                    false,
                    t.tr("Archive finished sub-sessions", "子任务完成后自动归档"),
                    Some(t.tr(
                        "Keep your sidebar clean once a delegated Bot task reports back.",
                        "委派子会话顺利汇报结果后自动归入历史记录。",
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
                ))
                .child(setting_row(
                    t,
                    "bots-open-board",
                    flashed,
                    false,
                    t.tr("Bots workspace", "Bots 协作台"),
                    Some(t.tr(
                        "Manage origami Bot personas and standing tasks.",
                        "前往 Bots 页面查看常驻助手与任务队列。",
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
                )),
        )
}

pub(crate) fn render_devtools_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();
    let open_menu = this.settings.open_menu;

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
    let term_pt = this.settings.terminal_font_size;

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

    col()
        .child(page_header(
            t,
            t.tr("Developer tools", "开发工具"),
            t.tr(
                "Git repository polling, integrated terminal shell and font size, and SSH targets.",
                "Git 仓库后台拉取、内置终端外壳与字号预览以及托管 SSH 主机。",
            ),
        ))
        .child(first_group_head(
            t,
            "Git",
            None,
            Some(
                ghost_btn(
                    t,
                    "btn-open-git-pane",
                    t.tr("Open Git pane", "打开 Git 面板"),
                    cx,
                    |this, window, cx| {
                        this.close_settings(window, cx);
                        this.show_pane(Some(Pane::Git), cx);
                    },
                )
                .into_any_element(),
            ),
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "devtools-git",
                    flashed,
                    true,
                    t.tr("Periodic background git fetch", "后台定时拉取远端分支状态"),
                    Some(t.tr(
                        "Refresh ahead/behind badges every 5 minutes for active projects.",
                        "每 5 分钟刷新活跃项目的远端领先/落后提交计数。",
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
                ))
                .child(setting_row(
                    t,
                    "devtools-git-stage",
                    flashed,
                    false,
                    t.tr(
                        "Include untracked files when committing",
                        "快速提交时默认包含未跟踪文件",
                    ),
                    Some(t.tr(
                        "Pre-check newly created files inside the Git side pane.",
                        "在右侧 Git 面板发起提交时默认勾选新建文件。",
                    )),
                    switch_btn(
                        t,
                        "sw-git-autostage",
                        this.settings.git_autostage_untracked,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.git_autostage_untracked =
                                !this.settings.git_autostage_untracked;
                            cx.notify();
                        },
                    ),
                )),
        )
        .child(group_head(
            t,
            t.tr("Terminal", "终端"),
            None,
            Some(
                ghost_btn(
                    t,
                    "btn-open-term-pane",
                    t.tr("Open Terminal", "打开终端面板"),
                    cx,
                    |this, window, cx| {
                        this.close_settings(window, cx);
                        this.show_pane(Some(Pane::Terminal), cx);
                    },
                )
                .into_any_element(),
            ),
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "devtools-term-shell",
                    flashed,
                    true,
                    t.tr("Default shell profile", "默认终端 Shell"),
                    Some(t.tr(
                        "Used when opening a new terminal tab.",
                        "新建内置终端标签页时默认使用的命令行程序。",
                    )),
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
                .child(setting_block_row(
                    t,
                    ("devtools-terminal", flashed, false),
                    (
                        t.tr("Terminal font size", "终端字体大小"),
                        Some(t.tr(
                            "Monospace size inside terminal panes.",
                            "内置终端窗口的等宽字符渲染字号。",
                        )),
                    ),
                    Some(term_size_seg.into_any_element()),
                    term_preview,
                ))
                .child(setting_row(
                    t,
                    "devtools-term-copy",
                    flashed,
                    false,
                    t.tr(
                        "Ctrl+C / Ctrl+V copy & paste when text is selected",
                        "选中文本时使用 Ctrl+C / Ctrl+V 复制粘贴",
                    ),
                    Some(t.tr(
                        "Sends SIGINT as usual when no terminal selection is active.",
                        "无选区时按 Ctrl+C 仍正常向进程发送中断信号。",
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
                )),
        )
        .child(group_head(
            t,
            t.tr("SSH servers", "SSH 服务器"),
            Some(0),
            None,
            None,
        ))
        .child(empty_state_card(
            t,
            "ServerStack02Icon",
            t.tr("No SSH servers configured", "尚未配置 SSH 服务器"),
            t.tr(
                "SSH key management and remote PTY tunnels are inactive in isolated UI mode.",
                "本地隔离预览模式不读取 ~/.ssh 配置或建立远程终端隧道。",
            ),
            None,
        ))
}

pub(crate) fn render_permissions_page(this: &mut Workbench, cx: &mut Context<Workbench>) -> Div {
    let t = this.theme;
    let flashed = this.settings.row_state();

    let policy_seg = segmented(
        t,
        "seg-perm-policy",
        this.settings.permission_policy,
        &[
            (0usize, t.tr("Ask", "询问确认")),
            (1, t.tr("Auto-edit", "自动编辑")),
            (2, t.tr("Read-only", "只读分析")),
        ],
        cx,
        |this, idx, _, cx| {
            this.settings.permission_policy = idx;
            cx.notify();
        },
    );

    col()
        .child(page_header(
            t,
            t.tr("Permissions", "权限"),
            t.tr(
                "Tool approval guardrails, desktop computer use, credentials, and site consents.",
                "工具调用审批护栏、桌面电脑操控、密钥保险箱与站点授权。",
            ),
        ))
        .child(first_group_head(
            t,
            t.tr("Command & edit guardrails", "命令与编辑护栏"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "permissions-guardrails",
                    flashed,
                    true,
                    t.tr("Default permission mode", "默认权限模式"),
                    Some(t.tr(
                        "Applies to newly created threads.",
                        "新建会话的初始审批等级。",
                    )),
                    policy_seg,
                ))
                .child(setting_row(
                    t,
                    "permissions-destructive-guard",
                    flashed,
                    false,
                    t.tr("Strict permissions", "收紧权限"),
                    Some(t.tr(
                        "Ask for confirmation before high-risk commands, settings edits, or new websites.",
                        "智能体执行高危命令、访问未授权项目或打开新网址前先弹出确认卡片。",
                    )),
                    switch_btn(
                        t,
                        "sw-perm-strict",
                        this.settings.strict_command_guard,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.strict_command_guard =
                                !this.settings.strict_command_guard;
                            cx.notify();
                        },
                    ),
                )),
        )
        .child(group_head(t, "Computer use", None, None, None))
        .child(card(t, false).child(setting_row(
            t,
            "permissions-computer-use",
            flashed,
            true,
            t.tr(
                "Allow computer use (cua-driver)",
                "允许操控桌面应用 (cua-driver)",
            ),
            Some(t.tr(
                "Disabled in isolated UI mode — desktop apps are never touched.",
                "本地隔离模式下已严格禁用，绝不操控宿主桌面或截取屏幕。",
            )),
            row()
                .gap(px(8.))
                .child(status_pill(
                    t,
                    PillTone::Neutral,
                    t.tr("Isolated off", "隔离禁用"),
                ))
                .child(switch_btn(t, "sw-cua-disabled", false, true, cx, |_, _, _| {})),
        )))
        .child(group_head(
            t,
            t.tr("Agent password vault", "智能体凭据"),
            Some(0),
            None,
            None,
        ))
        .child(empty_state_card(
            t,
            "Shield01Icon",
            t.tr("No scoped credentials stored", "未存储受管凭据"),
            t.tr(
                "OS Keychain / Credential Manager access is bypassed in isolated UI mode.",
                "本地隔离模式不访问操作系统凭据管理器。",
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
                "Built-in Kettu MCP capabilities, workspace document sync, and published shares.",
                "内置 Kettu MCP 能力开关、工作区文档同步与公开分享管理。",
            ),
        ))
        .child(
            card(t, true)
                .child(setting_row(
                    t,
                    "artifacts-mcp",
                    flashed,
                    true,
                    t.tr("Built-in Kettu MCP server", "启用内置 Kettu MCP 服务"),
                    Some(t.tr(
                        "Give agents `create_artifact`, `update_artifact`, canvas, and inline GenUI tools.",
                        "向智能体暴露 HTML 产物、多页画布与内联交互卡片工具。",
                    )),
                    switch_btn(
                        t,
                        "sw-art-mcp",
                        this.settings.artifacts_builtin_mcp,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.artifacts_builtin_mcp =
                                !this.settings.artifacts_builtin_mcp;
                            cx.notify();
                        },
                    ),
                ))
                .child(setting_row(
                    t,
                    "artifacts-save-project",
                    flashed,
                    false,
                    t.tr("Mirror documents into workspace folder", "同步保存产物文件到项目目录"),
                    Some(t.tr(
                        "Keep Markdown reports and HTML prototypes versioned alongside project code.",
                        "将生成的报告与原型副本同步到工作区以便版本控制。",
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
                ))
                .child(setting_row(
                    t,
                    "artifacts-open-gallery",
                    flashed,
                    false,
                    t.tr("Artifacts gallery", "产物库与画板"),
                    Some(t.tr(
                        "Browse interactive artifacts and preview decks.",
                        "前往「产物」页面或展开右侧画板预览。",
                    )),
                    row()
                        .gap(px(6.))
                        .child(secondary_btn(
                            t,
                            "btn-open-deck",
                            t.tr("Open Deck", "打开画板"),
                            None,
                            cx,
                            |this, window, cx| {
                                this.close_settings(window, cx);
                                this.show_pane(Some(Pane::Deck), cx);
                            },
                        ))
                        .child(secondary_btn(
                            t,
                            "btn-open-artifacts",
                            t.tr("Artifacts", "产物页"),
                            Some("ArrowUpRight01Icon"),
                            cx,
                            |this, window, cx| {
                                this.close_settings(window, cx);
                                this.navigate(Page::Artifacts, window, cx);
                            },
                        )),
                )),
        )
        .child(group_head(
            t,
            t.tr("Sharing", "分享"),
            Some(0),
            None,
            None,
        ))
        .child(empty_state_card(
            t,
            "Share08Icon",
            t.tr("No published links", "暂无公开分享链接"),
            t.tr(
                "Cloudflare Pages / Kettu cloud publishing is not connected in local isolated mode.",
                "本地隔离模式未连接云端发布服务，所有产物仅保留在本地内存。",
            ),
            None,
        ))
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

    let scratch_label = if this.settings.scratch_cleared {
        t.tr("Cleared", "已清理")
    } else {
        t.tr(
            "In-memory preview buffers only — user data folder untouched.",
            "仅限内存预览缓冲区，不读写用户磁盘数据目录。",
        )
    };

    col()
        .child(page_header(
            t,
            t.tr("Storage", "存储"),
            t.tr(
                "Active and archived sessions in this workbench, and temporary preview cache.",
                "当前工作台中的活跃会话、已归档会话以及临时预览缓存。",
            ),
        ))
        .child(first_group_head(
            t,
            t.tr("Sessions", "会话"),
            Some(arch_count),
            None,
            None,
        ))
        .child(sessions_card)
        .child(group_head(
            t,
            t.tr("Workspace & cache", "空间与缓存"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "storage-active-footprint",
                    flashed,
                    true,
                    t.tr("Active workbench sessions", "当前活跃会话"),
                    Some(&live_summary),
                    status_pill(t, PillTone::Accent, t.tr("In-memory", "内存会话")),
                ))
                .child(setting_row(
                    t,
                    "storage-scratch",
                    flashed,
                    false,
                    t.tr("Temporary preview cache", "临时预览缓存"),
                    Some(scratch_label),
                    secondary_btn(
                        t,
                        "btn-clear-scratch",
                        t.tr("Clean cache", "清理缓存"),
                        Some("Delete02Icon"),
                        cx,
                        |this, _, cx| {
                            this.settings.scratch_cleared = true;
                            let msg = this.theme.tr(
                                "Cleaned in-memory preview cache.",
                                "已清理内存中的临时预览缓存状态。",
                            );
                            this.notice(msg, cx);
                            cx.notify();
                        },
                    ),
                )),
        )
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

    col()
        .child(page_header(
            t,
            t.tr("Advanced", "高级"),
            t.tr(
                "Network proxy routing, protocol diagnostics, and developer inspection tools.",
                "网络代理路由、协议诊断日志与开发者调试工具。",
            ),
        ))
        .child(first_group_head(
            t,
            t.tr("Network proxy", "网络代理"),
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
                    t.tr("Proxy routing mode", "代理连接方式"),
                    Some(t.tr(
                        "Controls HTTP_PROXY / ALL_PROXY passed to agent processes and updates.",
                        "控制传递给编码智能体与更新器的网络代理配置。",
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
                    t.tr("Apply proxy rules to session browser", "同时应用于内置会话浏览器"),
                    Some(t.tr(
                        "Localhost and 127.0.0.1 dev servers always connect directly.",
                        "localhost 与 127.0.0.1 本地开发服务器始终保持直连。",
                    )),
                    switch_btn(
                        t,
                        "sw-proxy-browser",
                        this.settings.proxy_apply_browser,
                        false,
                        cx,
                        |this, _, cx| {
                            this.settings.proxy_apply_browser = !this.settings.proxy_apply_browser;
                            cx.notify();
                        },
                    ),
                )),
        )
        .child(group_head(
            t,
            t.tr("Diagnostics & developer", "诊断与开发者选项"),
            None,
            None,
            None,
        ))
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "advanced-diagnostics",
                    flashed,
                    true,
                    t.tr("Detailed protocol trace buffer", "记录详细协议通信追踪"),
                    Some(t.tr(
                        "Keep sanitized ACP / SDK frame logs in a ring buffer (secrets masked).",
                        "在环形内存缓冲区保留脱敏后的 ACP / SDK 消息帧日志。",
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
                    t.tr("Developer debug mode", "开发者调试模式"),
                    Some(t.tr(
                        "Expose raw turn IDs and layout timing markers in inspection views.",
                        "在检查视图中展示原始回合 ID 与渲染耗时标记。",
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
                            let active = this.sessions.iter().filter(|s| !s.archived).count();
                            let archived = this.sessions.iter().filter(|s| s.archived).count();
                            let summary = format!(
                                "Kettu 0.1.80 (Native GPUI)\nOS: {}\nDark: {}\nLocale: {}\nUI/Prose: {:.1}px / {:.1}px (Zoom {}%)\nSessions: {} active, {} archived",
                                std::env::consts::OS,
                                this.theme.dark,
                                if this.theme.zh { "zh-CN" } else { "en" },
                                this.theme.ui,
                                this.theme.prose,
                                this.settings.zoom_pct,
                                active,
                                archived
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
            (false, t.tr("Stable", "稳定版")),
            (true, t.tr("Beta", "预览版")),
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
            (false, "GitHub Releases"),
            (true, t.tr("Mirror", "高速镜像")),
        ],
        cx,
        |this, mirror, _, cx| {
            this.settings.update_mirror = mirror;
            cx.notify();
        },
    );

    let status_line = if checks == 0 {
        t.tr(
            "Kettu 0.1.80 · Native GPUI isolated build",
            "Kettu 0.1.80 · 原生 GPUI 本地隔离构建",
        )
        .to_owned()
    } else if t.zh {
        format!("已是当前最新隔离构建 (0.1.80) · 已检查 {checks} 次")
    } else {
        format!("Up to date in isolated mode (0.1.80) · checked {checks}x")
    };

    col()
        .child(page_header(
            t,
            t.tr("Updates", "更新"),
            t.tr(
                "Application release channel, automatic background updates, and extension checks.",
                "应用发布通道、后台自动更新与扩展安全检查。",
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
                                                    .child("Kettu 0.1.80"),
                                            )
                                            .child(status_pill(
                                                t,
                                                PillTone::Success,
                                                t.tr("Up to date", "已是最新"),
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
                        t.tr("Check now", "检查更新"),
                        Some("RefreshIcon"),
                        cx,
                        |this, _, cx| {
                            this.settings.update_checks_run += 1;
                            let msg = this.theme.tr(
                                "Kettu 0.1.80 is current (network updater disabled in isolated UI mode).",
                                "当前已是 Kettu 0.1.80（本地隔离模式不发起外部网络更新请求）。",
                            );
                            this.notice(msg, cx);
                            cx.notify();
                        },
                    )),
            ),
        )
        .child(
            card(t, false)
                .child(setting_row(
                    t,
                    "updates-channel",
                    flashed,
                    true,
                    t.tr("Release channel", "更新发布通道"),
                    Some(t.tr(
                        "Stable builds are signed for daily work; Beta previews upcoming features.",
                        "稳定版适合日常开发；预览版可提前体验新特性。",
                    )),
                    channel_seg,
                ))
                .child(setting_row(
                    t,
                    "updates-auto-download",
                    flashed,
                    false,
                    t.tr("Download updates automatically", "后台自动下载更新包"),
                    Some(t.tr(
                        "Stage signed releases quietly and apply on your next restart.",
                        "静默校验签名更新包，在下次重启应用时完成升级。",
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
                    t.tr("Download source", "更新下载源"),
                    Some(t.tr(
                        "Fallback mirror helps regions with restricted GitHub release downloads.",
                        "当 GitHub Releases 下载受限时可切换至镜像源。",
                    )),
                    source_seg,
                ))
                .child(setting_row(
                    t,
                    "updates-extensions",
                    flashed,
                    false,
                    t.tr(
                        "Auto-update verified Marketplace plugins",
                        "自动更新已验证的市场扩展与主题",
                    ),
                    Some(t.tr(
                        "Only updates extensions that request no new host permissions.",
                        "仅自动升级未申请额外主机权限的安全扩展与配色主题。",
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
            card(t, true)
                .child(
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
                )
                .child(if this.live.is_some() {
                    let status = ServiceStatus::current(this);
                    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
                    setting_row(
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
                                this.notice(this.theme.tr(
                                    "Copied version, platform, language, theme and service status.",
                                    "已复制版本、平台、语言、主题和服务状态。",
                                ), cx);
                            },
                        ),
                    )
                } else {
                    nav_row(
                        t,
                        ("about-jump-updates", false),
                        Some(icon("RefreshIcon", 16., t.c("shell-muted")).into_any_element()),
                        (
                            t.tr("Software updates", "软件更新与发布通道"),
                            Some(t.tr(
                                "Manage release channel and update checks.",
                                "前往「更新」分节查看发布通道与更新状态。",
                            )),
                        ),
                        Some(if this.settings.beta_channel {
                            "Beta"
                        } else {
                            "Stable"
                        }),
                        cx,
                        |this, _, cx| {
                            this.settings.open_section(SectionId::Updates);
                            cx.notify();
                        },
                    )
                })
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
                ))
                .child(setting_row(
                    t,
                    "about-contact",
                    flashed,
                    false,
                    t.tr("Contact & feedback", "联系与反馈邮箱"),
                    Some("hello@kettu.sh"),
                    secondary_btn(
                        t,
                        "btn-copy-email",
                        t.tr("Copy email", "复制邮箱"),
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
